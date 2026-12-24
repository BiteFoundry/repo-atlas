//! The PCHs a cache keeps between builds (`pch-cache/1`), in the folder beside the cache's named
//! `<cache folder>-pch`. Each PCH is `<generation>.pch`, never written again with other content;
//! the manifest `<salt16>-<group>-<lookup>.json` names it, with the digests of its inputs, and the
//! PCH's main file `<salt16>-<group>-<lookup>.h[pp]` stays beside it, where the PCH reads it from.
use super::{Built, Path, PathBuf, Pch, fs};
use crate::cache::{
    Kind, create_tmp, file_hash, hex, is_hex, is_tmp, salt16, salted_kind, split_salt,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Write};
use std::sync::OnceLock;
use std::sync::atomic::AtomicU64;

pub(crate) struct Store {
    dir: PathBuf,
    salt: String,
    /// what its manifests' names start with, as the cache's entries' do
    salt16: String,
    /// the manifests there when a unit alone in its group first looks
    names: OnceLock<Vec<String>>,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    kind: char,
    text: String,
    parent: Option<String>,
    generation: String,
    resource: Option<String>,
    /// each input and its content's digest
    deps: Vec<(PathBuf, String)>,
    /// where a new file would be read instead of an input ([`super::SearchDirs::shadows`])
    shadow_paths: Vec<PathBuf>,
}

/// A stored PCH whose inputs still have their content.
pub(super) struct Hit {
    pub(super) built: Built,
    pub(super) kind: char,
    pub(super) generation: [u8; 32],
    pub(super) parent: Option<[u8; 32]>,
    pub(super) manifest: PathBuf,
}

/// What the store has where a PCH is looked for.
#[allow(clippy::large_enum_variant)] // one lives at a time, on the stack
pub(super) enum HitOutcome {
    Hit(Hit),
    /// no manifest, or no PCH where it names one
    Missing,
    Corrupt,
    /// an input has other content now
    StaleDep,
    /// a new file would be read instead of an input
    Shadowed,
}

impl HitOutcome {
    /// Why a manifest that is there gives no PCH.
    pub(super) fn invalid(&self) -> Option<&'static str> {
        match self {
            Self::Hit(_) | Self::Missing => None,
            Self::Corrupt => Some("manifest_corrupt"),
            Self::StaleDep => Some("manifest_stale_dep"),
            Self::Shadowed => Some("manifest_shadowed"),
        }
    }
}

/// A pass's place in the store: its manifest's name, `<salt16>-<group>-<lookup>`, from its group,
/// its kind, its text and the PCH it builds on.
pub(super) struct Entry<'s> {
    store: &'s Store,
    name: String,
    kind: char,
    text: String,
    parent: Option<[u8; 32]>,
}

impl Store {
    /// The folder of the store beside the cache in `cache_dir`.
    pub(crate) fn dir_of(cache_dir: &Path) -> PathBuf {
        // without a trailing slash, which would put it inside
        let mut dir = cache_dir.components().collect::<PathBuf>().into_os_string();
        dir.push("-pch");
        dir.into()
    }

    /// What the file `name` of a store is to `prune_cache`. A PCH is live: which manifests name it
    /// is not looked up.
    pub(crate) fn file_kind(name: &str, obsolete: &BTreeSet<String>) -> Kind {
        let (salt, rest) = split_salt(name);
        let Some((stem, ext)) = rest.split_once('.') else {
            return Kind::Unknown;
        };
        let pch = salt.is_none() && is_hex(stem, 64);
        let named = (stem.split_once('-')).is_some_and(|(g, l)| is_hex(g, 32) && is_hex(l, 32));
        match ext {
            "pch" if pch => Kind::Live,
            "json" | "h" | "hpp" if named => salted_kind(salt, obsolete),
            _ if (pch || named) && is_tmp(ext) => Kind::Live,
            _ => Kind::Unknown,
        }
    }

    /// The store of the cache in `cache_dir` whose keys start with `salt` (its format, the
    /// extraction and the libclang it loads).
    pub(crate) fn new(cache_dir: &Path, salt: &str) -> Self {
        Self {
            dir: Self::dir_of(cache_dir),
            salt16: salt16(salt),
            salt: format!("pch-cache/1\n{salt}"),
            names: OnceLock::new(),
        }
    }

    /// The key of a group's command: its language, folder and arguments, and the header search
    /// environment ([`super::search_env`]).
    pub(super) fn group(&self, c_mode: bool, cwd: &Path, args: &[String]) -> String {
        let mut parts = vec![
            self.salt.clone(),
            if c_mode { "c" } else { "c++" }.into(),
            cwd.to_string_lossy().into_owned(),
        ];
        parts.extend(args.iter().cloned());
        for (name, value) in super::search_env(args) {
            parts.extend([name, value]);
        }
        hex(&digest(&parts)[..16])
    }

    pub(super) fn entry(
        &self,
        group: &str,
        kind: char,
        text: String,
        parent: Option<[u8; 32]>,
    ) -> Entry<'_> {
        let parent_hex = parent.map(|p| hex(&p)).unwrap_or_default();
        let lookup = digest(&[kind.to_string(), text.clone(), parent_hex]);
        Entry {
            store: self,
            name: format!("{}-{group}-{}", self.salt16, hex(&lookup[..16])),
            kind,
            text,
            parent,
        }
    }

    pub(super) fn pch_path(&self, generation: &[u8; 32]) -> PathBuf {
        self.dir.join(format!("{}.pch", hex(generation)))
    }

    /// The stored PCH of `group`, built on no other, whose kind and text `fits`: the longest text
    /// first; without one, why the first that fits is none.
    pub(super) fn find(&self, group: &str, fits: impl Fn(char, &str) -> bool) -> HitOutcome {
        let names = self.names.get_or_init(|| {
            let entries = fs::read_dir(&self.dir).into_iter().flatten().flatten();
            let names = entries.filter_map(|e| e.file_name().into_string().ok());
            names.filter(|n| n.ends_with(".json")).collect()
        });
        let ours = format!("{}-{group}-", self.salt16);
        let mut found: Vec<(Manifest, PathBuf)> = Vec::new();
        let mut saw_corrupt = false;
        for n in names.iter().filter(|n| n.starts_with(&ours)) {
            let path = self.dir.join(n);
            match read_manifest(&path) {
                Ok(m) if m.parent.is_none() && fits(m.kind, &m.text) => found.push((m, path)),
                Ok(_) => {}
                Err(HitOutcome::Corrupt) => saw_corrupt = true,
                Err(_) => {}
            }
        }
        found.sort_by(|a, b| (b.0.text.len().cmp(&a.0.text.len())).then_with(|| a.1.cmp(&b.1)));
        let mut first = if saw_corrupt {
            HitOutcome::Corrupt
        } else {
            HitOutcome::Missing
        };
        for (m, path) in found {
            match self.hit(m, path) {
                hit @ HitOutcome::Hit(_) => return hit,
                other if matches!(first, HitOutcome::Missing) => first = other,
                _ => {}
            }
        }
        first
    }

    /// `m`'s PCH when it is there, every input still has its content and no file shadows one.
    fn hit(&self, m: Manifest, manifest: PathBuf) -> HitOutcome {
        let Some(generation) = unhex(&m.generation) else {
            return HitOutcome::Corrupt;
        };
        let path = self.pch_path(&generation);
        if !(m.deps.iter()).all(|(p, d)| file_hash(p).is_some_and(|h| hex(&h) == *d)) {
            return HitOutcome::StaleDep;
        }
        if m.shadow_paths.iter().any(|p| p.is_file()) {
            return HitOutcome::Shadowed;
        }
        if !path.exists() {
            return HitOutcome::Missing;
        }
        HitOutcome::Hit(Hit {
            built: Built {
                path,
                dir: self.dir.clone(),
                resource: m.resource,
                deps: m.deps.into_iter().map(|(p, _)| p).collect(),
            },
            kind: m.kind,
            generation,
            parent: m.parent.as_deref().and_then(unhex),
            manifest,
        })
    }
}

impl Entry<'_> {
    fn manifest(&self) -> PathBuf {
        self.store.dir.join(format!("{}.json", self.name))
    }

    pub(super) fn load(&self) -> HitOutcome {
        let path = self.manifest();
        match read_manifest(&path) {
            Ok(m) => self.store.hit(m, path),
            Err(none) => none,
        }
    }

    /// The PCH's main file: the text, written once beside the manifest.
    pub(super) fn header(&self, ext: &str) -> Option<PathBuf> {
        let path = self.store.dir.join(format!("{}.{ext}", self.name));
        if !path.exists() {
            fs::create_dir_all(&self.store.dir).ok()?;
            write_new(&path, |f| f.write_all(self.text.as_bytes()))?;
        }
        Some(path)
    }

    /// Keeps the PCH built at `pch.path` under its generation, then names it in the manifest,
    /// and gives `pch` its generation. Not kept when an input cannot be read.
    pub(super) fn save(&self, pch: &mut Pch, shadow_paths: Vec<PathBuf>) -> Option<()> {
        let mut deps: Vec<(PathBuf, String)> = (pch.deps.iter())
            .map(|p| Some((p.clone(), hex(&file_hash(p)?))))
            .collect::<Option<_>>()?;
        deps.sort();
        let listed = serde_json::to_string(&deps).ok()?;
        let generation = digest(&[self.store.salt.clone(), self.name.clone(), listed]);
        let path = self.store.pch_path(&generation);
        let size = |p: &Path| fs::metadata(p).map(|m| m.len()).ok();
        // the same generation has the same content: one there is rewritten only when it is not
        // whole (its size differs)
        if size(&path) != size(&pch.path) {
            write_new(&path, |f| {
                let mut src = File::open(&pch.path)?;
                io::copy(&mut src, f).map(drop)
            })?;
        }
        let m = Manifest {
            kind: self.kind,
            text: self.text.clone(),
            parent: self.parent.map(|p| hex(&p)),
            generation: hex(&generation),
            resource: pch.resource.clone(),
            deps,
            shadow_paths,
        };
        let manifest = self.manifest();
        let json = serde_json::to_vec(&m).ok()?;
        write_new(&manifest, |f| f.write_all(&json))?;
        pch.generation_id = Some(generation);
        pch.parent_generation_id = self.parent;
        pch.manifest = Some(manifest);
        Some(())
    }
}

#[allow(clippy::result_large_err)]
fn read_manifest(path: &Path) -> Result<Manifest, HitOutcome> {
    let bytes = fs::read(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => HitOutcome::Missing,
        _ => HitOutcome::Corrupt,
    })?;
    serde_json::from_slice(&bytes).map_err(|_| HitOutcome::Corrupt)
}

/// Writes `path` through a file of its own beside it, renamed into place: a reader sees the old
/// file or the new one, whole.
fn write_new(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> Option<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    write_new_from(&NEXT, path, write)
}

fn write_new_from(
    next: &AtomicU64,
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> Option<()> {
    let (tmp, mut file) = create_tmp(path, next).ok()?;
    let done = write(&mut file).and_then(|()| {
        drop(file);
        fs::rename(&tmp, path)
    });
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done.ok()
}

fn digest(parts: &[String]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0u8]);
    }
    h.finalize().into()
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    (s.len() == 64).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn names_start_with_the_salt_the_caches_entries_have() {
        let store = Store::new(Path::new("a/cache/"), "salt");
        assert_eq!(store.dir, Path::new("a/cache-pch"));
        let group = store.group(true, Path::new("/w"), &[]);
        let manifest = store.entry(&group, 'p', "text".into(), None).manifest();
        let name = manifest.file_name().unwrap().to_str().unwrap();
        let salt = salt16("salt");
        assert!(name.starts_with(&format!("{salt}-{group}-")), "{name}");
        let (none, obsolete) = (BTreeSet::new(), BTreeSet::from([salt.clone()]));
        assert_eq!(Store::file_kind(name, &none), Kind::Live);
        assert_eq!(Store::file_kind(name, &obsolete), Kind::ObsoleteSalt);
        let legacy = name.strip_prefix(&format!("{salt}-")).unwrap();
        assert_eq!(Store::file_kind(legacy, &none), Kind::LegacyKey);
        let pch = store.pch_path(&[7; 32]);
        let pch = pch.file_name().unwrap().to_str().unwrap();
        assert_eq!(Store::file_kind(pch, &obsolete), Kind::Live);
    }

    #[test]
    fn a_colliding_temporary_file_is_neither_cut_nor_removed() {
        let dir = std::env::temp_dir().join(format!("atlas-pch-collide-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("g.pch");
        let next = AtomicU64::new(3);
        let theirs = path.with_extension(format!("tmp.{}.3", std::process::id()));
        fs::write(&theirs, "theirs").unwrap();
        write_new_from(&next, &path, |f| f.write_all(b"ours")).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"ours");
        // a write that fails takes its own file away only
        let failed = write_new_from(&next, &path, |_| Err(std::io::ErrorKind::Other.into()));
        assert!(failed.is_none());
        assert_eq!(next.load(Ordering::Relaxed), 6);
        assert_eq!(fs::read(&theirs).unwrap(), b"theirs");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }
}
