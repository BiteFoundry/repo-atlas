use crate::config::ConfigV2;
use anyhow::{Context, Result, ensure};
use atlas_common::cdb_path::{
    PathMap, Syntax, command_syntax, compiler_syntax, expand_response_files_strict, split_command,
    split_windows,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemapPaths {
    pub original_root: PathBuf,
    pub workspace: PathBuf,
    pub gen_dir: PathBuf,
    pub input: PathBuf,
    pub cdb_dir: PathBuf,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateIdentity {
    pub candidate_id: String,
    pub parent_snapshot_id: String,
    pub source_sha256: String,
    pub gen_sha256: String,
    pub cdb_sha256: String,
    pub binary_sha256: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnitCoverage {
    pub unit: String,
    pub includes: Vec<String>,
    pub status: String,
}
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    #[serde(default)]
    pub unit_coverage: Vec<UnitCoverage>,
    #[serde(default)]
    pub skipped_unit_files: Vec<String>,
    #[serde(default)]
    pub failed_units: Vec<String>,
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

impl CandidateIdentity {
    pub fn compute(
        parent_snapshot_id: &str,
        source_sha256: &str,
        gen_sha256: &str,
        cdb_sha256: &str,
        binary_sha256: &str,
    ) -> Self {
        let mut hash = Sha256::new();
        for part in [
            parent_snapshot_id,
            source_sha256,
            gen_sha256,
            cdb_sha256,
            binary_sha256,
        ] {
            hash.update(part);
        }
        Self {
            candidate_id: format!("cand:{}", &hex(&hash.finalize())[..16]),
            parent_snapshot_id: parent_snapshot_id.into(),
            source_sha256: source_sha256.into(),
            gen_sha256: gen_sha256.into(),
            cdb_sha256: cdb_sha256.into(),
            binary_sha256: binary_sha256.into(),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Entry {
    directory: String,
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    #[serde(skip_serializing)]
    command: Option<String>,
    arguments: Option<Vec<String>>,
}

fn absolute(raw: &str) -> bool {
    Path::new(raw).has_root()
        || matches!(
            raw.as_bytes(),
            [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]
        )
}

fn resolve(base: &Path, raw: &str) -> PathBuf {
    let raw = raw.replace('\\', "/");
    let path = if absolute(&raw) {
        PathBuf::from(raw)
    } else {
        base.join(raw)
    };
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => (),
            _ => out.push(c),
        }
    }
    out
}

// A missing output can still have an existing parent linked into the client.
fn real_path(path: &Path) -> Result<PathBuf> {
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(real) => return Ok(real.join(path.strip_prefix(ancestor)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path.to_owned())
}

fn under(path: &Path, root: &Path) -> bool {
    if cfg!(windows) || root.to_string_lossy().as_bytes().get(1) == Some(&b':') {
        Path::new(&path.to_string_lossy().to_ascii_lowercase())
            .starts_with(root.to_string_lossy().to_ascii_lowercase())
    } else {
        path.starts_with(root)
    }
}

struct Original {
    root: PathBuf,
    real: PathBuf,
}
impl Original {
    fn new(paths: &RemapPaths) -> Result<Self> {
        let root = resolve(
            &std::env::current_dir()?,
            &paths.original_root.to_string_lossy(),
        );
        Ok(Self {
            real: real_path(&root)?,
            root,
        })
    }
    fn check(&self, flag: &str, path: &Path) -> Result<()> {
        // Even SDK prefixes cannot exempt a client path or an alias of it.
        ensure!(
            !under(path, &self.root) && !under(&real_path(path)?, &self.real),
            "{flag}: original source path {}",
            path.display()
        );
        Ok(())
    }
}

fn quote(word: &str, syntax: Syntax) -> String {
    if syntax == Syntax::Gnu {
        return format!("'{}'", word.replace('\'', "'\\''"));
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in word.chars() {
        if c == '"' {
            out.extend(std::iter::repeat_n('\\', slashes + 1));
        }
        out.push(c);
        slashes = if c == '\\' { slashes + 1 } else { 0 };
    }
    out.extend(std::iter::repeat_n('\\', slashes));
    out.push('"');
    out
}

const FLAGS: &[&str] = &[
    "-include-pch",
    "-isysroot",
    "/external:I",
    "/Fo:",
    "-isystem",
    "-iquote",
    "-idirafter",
    "-include",
    "-imacros",
    "--sysroot",
    "-I",
    "-o",
    "/I",
    "/FI",
    "/Fo",
];

struct Database {
    map: PathMap,
    original: Original,
    dir: PathBuf,
    files: BTreeMap<String, Vec<u8>>,
}
impl Database {
    fn path(&self, base: &Path, flag: &str, raw: &str) -> Result<String> {
        let mapped = self.map.apply_path(&resolve(base, raw));
        let path = resolve(base, &mapped.to_string_lossy());
        self.original.check(flag, &path)?;
        Ok(path.to_string_lossy().into_owned())
    }
    fn rewrite(&mut self, entry: &mut Entry, base: &Path) -> Result<()> {
        let dir = resolve(base, &entry.directory);
        let path = |flag: &str, raw: &str| self.path(&dir, flag, raw);
        entry.directory = self.path(base, "directory", &entry.directory)?;
        entry.file = path("file", &entry.file)?;
        if let Some(output) = &mut entry.output {
            *output = path("output", output)?;
        }
        let (mut args, syntax) = if let Some(args) = entry.arguments.take() {
            let syntax = compiler_syntax(args.first().context("empty arguments")?);
            (args, syntax)
        } else {
            let command = entry
                .command
                .as_deref()
                .context("missing command or arguments")?;
            let syntax = command_syntax(command);
            (
                match syntax {
                    Syntax::Gnu => split_command(command),
                    Syntax::Windows => split_windows(command),
                },
                syntax,
            )
        };
        let compiler = args.first_mut().context("empty command")?;
        if compiler.contains(['/', '\\']) {
            *compiler = path("compiler", compiler)?;
        }

        // Keep flag/value pairing across response file boundaries.
        let mut pending = None;
        for arg in args.iter_mut().skip(1) {
            let rsp = arg.starts_with('@') && arg.len() > 1;
            let mut expanded;
            let words = if rsp {
                expanded = expand_response_files_strict(vec![arg.clone()], &dir, syntax)?;
                expanded.as_mut_slice()
            } else {
                std::slice::from_mut(arg)
            };
            for word in words.iter_mut() {
                let map = |flag: &str, raw: &str| self.path(&dir, flag, raw);
                if let Some(flag) = pending.take() {
                    *word = map(flag, word)?;
                } else if let Some(flag) = FLAGS
                    .iter()
                    .copied()
                    .find(|f| word.starts_with(f) && !word.starts_with("-openmp"))
                {
                    let value = &word[flag.len()..];
                    if value.is_empty() {
                        pending = Some(flag);
                    } else {
                        let value = value.strip_prefix('=').unwrap_or(value);
                        *word =
                            format!("{}{}", &word[..word.len() - value.len()], map(flag, value)?);
                    }
                } else if let Some((flag, value)) = word.split_once('=')
                    && absolute(value.trim_matches('"'))
                {
                    self.original
                        .check(flag, &resolve(&dir, value.trim_matches('"')))?;
                } else if !word.starts_with('-')
                    && (word.contains(['/', '\\']) || Path::new(word).extension().is_some())
                    && !(word.starts_with('/')
                        && !word[1..].contains('/')
                        && syntax == Syntax::Windows
                        && !word.contains('.'))
                {
                    *word = map("argument", word)?;
                }
            }
            if rsp {
                let data = words
                    .iter()
                    .map(|w| quote(w, syntax))
                    .collect::<Vec<_>>()
                    .join(" ");
                let name = format!("rsp/{}.rsp", &hex(&Sha256::digest(&data))[..16]);
                *arg = format!("@{}", self.dir.join(&name).display());
                self.files.insert(name, data.into_bytes());
            }
        }
        ensure!(pending.is_none(), "missing path for {pending:?}");
        entry.arguments = Some(args);
        Ok(())
    }
}

fn mapped(config: &ConfigV2, paths: &RemapPaths) -> Result<Database> {
    let input = std::path::absolute(&paths.input)?;
    ensure!(
        input.symlink_metadata()?.is_file(),
        "expected regular CDB {}",
        input.display()
    );
    let mut entries: Vec<Entry> = serde_json::from_slice(&fs::read(&input)?)?;
    let slot = paths
        .workspace
        .parent()
        .context("workspace missing parent")?;
    let specs: Vec<_> = config
        .cpp
        .path_map
        .iter()
        .map(|s| {
            s.replace("{workspace}", &paths.workspace.to_string_lossy())
                .replace("{gen_dir}", &paths.gen_dir.to_string_lossy())
                .replace("{build_dir}", &slot.join("build").to_string_lossy())
                .replace("{tmp}", &slot.join("tmp").to_string_lossy())
                .replace("{cdb}", &paths.cdb_dir.to_string_lossy())
                .replace("{cdb_out}", &input.to_string_lossy())
        })
        .collect();
    let mut db = Database {
        map: PathMap::parse(&specs)?,
        original: Original::new(paths)?,
        dir: std::path::absolute(&paths.cdb_dir)?,
        files: BTreeMap::new(),
    };
    for (index, entry) in entries.iter_mut().enumerate() {
        db.rewrite(entry, input.parent().unwrap())
            .map_err(|e| anyhow::anyhow!("CDB entry {index}: {e:#}"))?;
    }
    db.files.insert(
        "compile_commands.json".into(),
        serde_json::to_vec_pretty(&entries)?,
    );
    Ok(db)
}

pub(crate) fn mapped_digest(config: &ConfigV2, paths: &RemapPaths) -> Result<String> {
    let mut hash = Sha256::new();
    for data in mapped(config, paths)?.files.values() {
        hash.update(data);
    }
    Ok(hex(&hash.finalize()))
}

/// Return the digest of the remapped database and response files.
pub fn remap(config: &ConfigV2, paths: &RemapPaths) -> Result<String> {
    let db = mapped(config, paths)?;
    let mut hash = Sha256::new();
    let source = paths.input.canonicalize()?;
    for (name, data) in db.files {
        let target = db.dir.join(name);
        db.original.check("CDB output", &target)?;
        ensure!(
            real_path(&target)? != source,
            "CDB output would overwrite input"
        );
        fs::create_dir_all(target.parent().unwrap())?;
        // Never truncate the input through a hard link left in the output directory.
        if target.try_exists()? {
            fs::remove_file(&target)?;
        }
        fs::File::create_new(target)?.write_all(&data)?;
        hash.update(data);
    }
    Ok(hex(&hash.finalize()))
}

pub fn check_generated(paths: &RemapPaths, headers: &[PathBuf]) -> Result<()> {
    let original = Original::new(paths)?;
    for header in headers {
        let data = fs::read(header).with_context(|| header.display().to_string())?;
        for (i, line) in String::from_utf8_lossy(&data)
            .trim_start_matches('\u{feff}')
            .lines()
            .enumerate()
        {
            let Some(rest) = line
                .trim_start()
                .strip_prefix('#')
                .and_then(|s| s.trim_start().strip_prefix("include"))
            else {
                continue;
            };
            let rest = rest.trim_start();
            let end = match rest.chars().next() {
                Some('"') => '"',
                Some('<') => '>',
                _ => continue,
            };
            if let Some((raw, _)) = rest[1..].split_once(end)
                && absolute(raw)
            {
                let location = format!("{}:{} #include", header.display(), i + 1);
                // The compiler follows symlinks before processing '..' in the header.
                if Path::new(raw).is_absolute() {
                    original.check(&location, Path::new(raw))?;
                }
                original.check(&location, &resolve(&paths.gen_dir, raw))?;
            }
        }
    }
    Ok(())
}

/// The coverage of a complete C/C++ `build --report` of `base`. Shard and pch-warm reports fail.
pub fn load_full_report(path: &Path, base: &atlas_model::Atlas) -> Result<Coverage> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Full {
        lang: String,
        targets_from: String,
        translation_units: usize,
        functions: Option<usize>,
        #[serde(flatten)]
        coverage: Coverage,
    }
    let shown = || format!("build report {}", path.display());
    let r: Full =
        serde_json::from_slice(&fs::read(path).with_context(shown)?).with_context(shown)?;
    let units = &r.coverage.unit_coverage;
    ensure!(
        matches!(r.lang.as_str(), "cpp" | "c")
            && !r.targets_from.trim().is_empty()
            && !units.is_empty()
            && units.iter().all(|u| !u.unit.trim().is_empty())
            && r.translation_units == units.len()
            && (base.base.functions.is_empty() || r.functions.unwrap_or(0) > 0),
        "{}: not the report of a complete C/C++ build",
        shown()
    );
    let mut covered: Vec<_> = units.iter().map(|u| &u.unit).collect();
    let mut expected: Vec<_> = (base.compile_config.iter())
        .flat_map(|c| &c.units)
        .collect();
    covered.sort();
    expected.sort();
    ensure!(
        covered == expected,
        "{}: unitCoverage differs from the atlas's compileConfig.units",
        shown()
    );
    Ok(r.coverage)
}

pub fn check_coverage(
    parent: &Coverage,
    candidate: &Coverage,
    changed_files: &[String],
) -> Result<()> {
    ensure!(
        candidate.failed_units.is_empty(),
        "failed TUs: {:?}",
        candidate.failed_units
    );
    let changed: BTreeSet<_> = changed_files.iter().collect();
    let mut expected = BTreeSet::new();
    let mut included = BTreeSet::new();
    for u in parent.unit_coverage.iter().chain(&candidate.unit_coverage) {
        if changed.contains(&u.unit) {
            expected.insert(&u.unit);
        }
        for h in u.includes.iter().filter(|h| changed.contains(h)) {
            expected.insert(&u.unit);
            included.insert(h);
        }
    }
    for file in changed {
        let ext = Path::new(file)
            .extension()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(
            ext.to_str(),
            Some("h" | "hh" | "hpp" | "hxx" | "inl" | "inc" | "ipp" | "tpp" | "cuh")
        ) {
            ensure!(
                included.contains(file) || expected.contains(file),
                "no affected TU for header {file}"
            );
        } else {
            expected.insert(file);
        }
    }
    let ok: BTreeSet<_> = candidate
        .unit_coverage
        .iter()
        .filter(|u| u.status == "ok")
        .map(|u| &u.unit)
        .collect();
    let missing: Vec<_> = expected
        .into_iter()
        .filter(|u| candidate.skipped_unit_files.contains(u) || !ok.contains(u))
        .collect();
    ensure!(
        missing.is_empty(),
        "missing, skipped or failed TUs: {missing:?}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture(name: &str) -> Result<RemapPaths> {
        let root = std::env::temp_dir().join(format!("atlas cdb {name} {}", std::process::id()));
        fs::create_dir(&root)?;
        fs::create_dir(root.join("client"))?;
        Ok(RemapPaths {
            original_root: root.join("client"),
            workspace: root.join("frozen-src"),
            gen_dir: root.join("gen"),
            input: root.join("raw.json"),
            cdb_dir: root.join("cdb"),
        })
    }

    #[test]
    fn relative_nested_and_msvc() -> Result<()> {
        let p = fixture("nested")?;
        let mut cfg = ConfigV2::default();
        let root = p.original_root.display();
        cfg.cpp.path_map = vec![
            format!("{root}={{workspace}}"),
            format!("{root}/generated={{gen_dir}}"),
            format!("{root}/out={{build_dir}}"),
        ];
        let original=json!([{"directory":"./client","file":"./main.cpp","output":"out/main.obj","command":"cl.exe /c main.cpp @first /Foout/main.obj"},
        {"directory":"client","file":"main.c","arguments":["/usr/bin/cc","-Iinc","--sysroot=out","-include","generated/g.h","-o","out/a","main.c"]}]).to_string();
        fs::write(&p.input, &original)?;
        fs::write(p.original_root.join("first"), "/I\"inc dir\" @second")?;
        let second = p.original_root.join("second");
        assert!(remap(&cfg, &p).unwrap_err().to_string().contains("second"));
        fs::write(&second, "@first")?;
        assert!(remap(&cfg, &p).unwrap_err().to_string().contains("cycle"));
        fs::write(&second, "/FI generated/g.h /Iinc /FIgenerated/h.h")?;
        fs::create_dir(&p.cdb_dir)?;
        fs::hard_link(&p.input, p.cdb_dir.join("compile_commands.json"))?;
        let hash = remap(&cfg, &p)?;
        assert_eq!(hash.len(), 64);
        assert_eq!(remap(&cfg, &p)?, hash);
        assert_eq!(fs::read_to_string(&p.input)?, original);
        let db: Vec<Entry> =
            serde_json::from_slice(&fs::read(p.cdb_dir.join("compile_commands.json"))?)?;
        assert_eq!(Path::new(&db[0].directory), p.workspace);
        assert_eq!(Path::new(&db[0].file), p.workspace.join("main.cpp"));
        let build = p.workspace.with_file_name("build");
        assert_eq!(
            Path::new(db[0].output.as_ref().unwrap()),
            build.join("main.obj")
        );
        let args = db[0].arguments.clone().unwrap();
        assert!(Path::new(&args[3][1..]).starts_with(p.cdb_dir.join("rsp")));
        let args = expand_response_files_strict(args, &p.workspace, Syntax::Windows)?;
        assert_eq!(args[1], "/c");
        assert_eq!(Path::new(&args[3][2..]), p.workspace.join("inc dir"));
        assert_eq!(args[4], "/FI");
        assert_eq!(Path::new(&args[5]), p.gen_dir.join("g.h"));
        assert_eq!(Path::new(&args[6][2..]), p.workspace.join("inc"));
        assert_eq!(Path::new(&args[7][3..]), p.gen_dir.join("h.h"));
        assert_eq!(Path::new(&args[8][3..]), build.join("main.obj"));
        let args = db[1].arguments.as_ref().unwrap();
        assert_eq!(Path::new(&args[2]["--sysroot=".len()..]), build);
        assert_eq!(Path::new(&args[4]), p.gen_dir.join("g.h"));
        fs::write(second, "/FIother.h")?;
        assert_ne!(remap(&cfg, &p)?, hash);
        let mut same = p;
        let root = same.input.parent().unwrap().to_owned();
        same.input = root.join("compile_commands.json");
        same.cdb_dir = root.clone();
        fs::write(&same.input, "[]")?;
        assert!(remap(&cfg, &same).is_err());
        assert_eq!(fs::read_to_string(&same.input)?, "[]");
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn sdk_cannot_exempt_client_or_generated_includes() -> Result<()> {
        let p = fixture("leak")?;
        let mut cfg = ConfigV2::default();
        cfg.cpp
            .allowed_external_prefixes
            .push(p.original_root.clone());
        fs::write(
            &p.input,
            json!([{"directory":".","file":"main.cpp","arguments":["cl","@outer"]}]).to_string(),
        )?;
        let root = p.input.parent().unwrap();
        fs::write(root.join("outer"), "@inner")?;
        fs::write(root.join("inner"), "/FIclient/bad.h")?;
        let err = remap(&cfg, &p).unwrap_err().to_string();
        for part in ["entry 0", "/FI", "bad.h"] {
            assert!(err.contains(part), "{err}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&p.original_root, root.join("sdk"))?;
            fs::write(root.join("inner"), "/I sdk/missing")?;
            assert!(remap(&cfg, &p).unwrap_err().to_string().contains("/I"));
        }
        let header = root.join("generated.h");
        #[cfg(unix)]
        {
            fs::create_dir(p.original_root.join("sub"))?;
            std::os::unix::fs::symlink(p.original_root.join("sub"), root.join("alias"))?;
            fs::write(
                &header,
                format!("#include \"{}/alias/../bad.h\"", root.display()),
            )?;
            assert!(check_generated(&p, std::slice::from_ref(&header)).is_err());
        }
        for delimiters in [('"', '"'), ('<', '>')] {
            fs::write(
                &header,
                format!(
                    "#pragma once\n # include {}{}/bad.h{}",
                    delimiters.0,
                    p.original_root.display(),
                    delimiters.1
                ),
            )?;
            let err = check_generated(&p, std::slice::from_ref(&header))
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("generated.h:2") && err.contains("bad.h"),
                "{err}"
            );
        }
        fs::write(&header, "#include <vector>\n#include \"relative.h\"")?;
        check_generated(&p, &[header])?;
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn response_quoting_and_identity() {
        for word in ["", r#"a\' b\"c\\"#, "a b", "'x'"] {
            assert_eq!(split_command(&quote(word, Syntax::Gnu)), [word]);
            assert_eq!(split_windows(&quote(word, Syntax::Windows)), [word]);
        }
        let id = CandidateIdentity::compute("a", "b", "c", "", "");
        assert_eq!(id.candidate_id, "cand:ba7816bf8f01cfea");
    }

    #[test]
    fn coverage_requires_parent_and_candidate_tus() -> Result<()> {
        let unit = |s: &str| UnitCoverage {
            unit: s.into(),
            includes: vec!["api.h".into()],
            status: "ok".into(),
        };
        let coverage = |s: &str| Coverage {
            unit_coverage: vec![unit(s)],
            skipped_unit_files: vec![],
            failed_units: vec![],
        };
        let parent = coverage("old.cc");
        let mut next = coverage("new.cc");
        let check = |c: &Coverage| check_coverage(&parent, c, &["api.h".into()]);
        assert!(check(&next).unwrap_err().to_string().contains("old.cc"));
        next.unit_coverage.push(unit("old.cc"));
        check(&next)?;
        for file in ["missing.cc", "unused.h"] {
            assert!(check_coverage(&parent, &next, &[file.into()]).is_err());
        }
        next.failed_units.push("another.cc".into());
        assert!(check(&next).is_err());
        next.failed_units.clear();
        next.skipped_unit_files.push("new.cc".into());
        assert!(check(&next).is_err());
        next.skipped_unit_files.clear();
        next.unit_coverage[0].status = "failed".into();
        assert!(check(&next).is_err());
        Ok(())
    }
}
