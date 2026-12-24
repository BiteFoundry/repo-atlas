use anyhow::Context;
use atlas_common::config::Config;
use atlas_model::{hash::body_hash, schema::Function};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
};
use tree_sitter::{Language, Node, Parser, Tree};

const IGNORED_DIRS: &[&str] = &[".git", "vendor", "testdata", "node_modules", "target"];

#[derive(Debug)]
pub(crate) struct GoModule {
    pub dir: String,
    pub path: String,
    pub replaces: HashMap<String, String>,
}

pub(crate) struct GoFile {
    pub file: String,
    pub stem: String,
    pub pkg_name: String,
    pub pkg_id: String,
    pub is_test: bool,
    pub source: String,
    pub tree: Tree,
}

pub(crate) struct Project {
    pub files: Vec<GoFile>,
    pub modules: Vec<GoModule>,
    /// `pkg_id` -> declared Go `package <name>`
    pub pkg_names: HashMap<String, String>,
    /// `(dir, is_external_test)` -> `pkg_id`
    pub dir_pkgs: HashMap<String, String>,
}

impl Project {
    pub fn load(root: &Path, config: &Config) -> anyhow::Result<Self> {
        let mut go_paths = Vec::new();
        let mut mod_paths = Vec::new();
        collect_files(root, root, config, &mut go_paths, &mut mod_paths)?;
        go_paths.sort();
        mod_paths.sort();

        let canon_root = fs::canonicalize(root).ok();
        let mut modules = Vec::new();
        for mp in &mod_paths {
            match parse_go_mod(root, canon_root.as_deref(), mp) {
                Ok(m) => modules.push(m),
                Err(err) => eprintln!("WARN: {} 건너뜀: {err}", rel_slash(root, mp)),
            }
        }
        // Sort longest dir first so nested go.mod wins over root go.mod.
        modules.sort_by(|a, b| {
            b.dir
                .len()
                .cmp(&a.dir.len())
                .then_with(|| a.dir.cmp(&b.dir))
        });

        let language: Language = tree_sitter_go::LANGUAGE.into();
        Parser::new().set_language(&language)?;
        // `Parser` is not `Sync`, so each file gets its own; the grammar was checked just above.
        let parsed = atlas_common::par::map(
            go_paths.len(),
            |_| 1,
            |i| parse_file(&go_paths[i], &language),
        );

        let mut files = Vec::new();
        let mut pkg_names = HashMap::new();
        let mut dir_pkgs = HashMap::new();

        for (path, parsed) in go_paths.iter().zip(parsed) {
            let rel = rel_slash(root, path);
            // Warned here, not on the worker threads, so that the warnings come in path order.
            let (source, tree) = match parsed {
                Ok(parsed) => parsed,
                Err(err) => {
                    eprintln!("WARN: {rel} 건너뜀: {err}");
                    continue;
                }
            };
            let dir = rel
                .rsplit_once('/')
                .map_or_else(String::new, |(d, _)| d.to_owned());
            let file_name = rel.rsplit_once('/').map_or(rel.as_str(), |(_, f)| f);
            let stem = file_name
                .strip_suffix(".go")
                .unwrap_or(file_name)
                .to_owned();
            let is_test = file_name.ends_with("_test.go");
            let pkg_name = extract_package_name(tree.root_node(), &source)
                .unwrap_or_else(|| "main".to_owned());
            let is_ext_test = is_test && pkg_name.ends_with("_test");
            let pkg_id = if dir.is_empty() {
                pkg_name.clone()
            } else if is_ext_test {
                format!("{dir}_test")
            } else {
                dir.clone()
            };
            pkg_names
                .entry(pkg_id.clone())
                .or_insert_with(|| pkg_name.clone());
            if !is_ext_test {
                dir_pkgs
                    .entry(dir.clone())
                    .or_insert_with(|| pkg_id.clone());
            }
            files.push(GoFile {
                file: rel,
                stem,
                pkg_name,
                pkg_id,
                is_test,
                source,
                tree,
            });
        }

        Ok(Self {
            files,
            modules,
            pkg_names,
            dir_pkgs,
        })
    }

    /// Resolve a Go import path (e.g. `"github.com/org/repo/pkg/foo"`) to a workspace `pkg_id`.
    pub fn resolve_import(&self, import_path: &str) -> Option<String> {
        for m in &self.modules {
            // Check local replace directives first.
            for (old, local_dir) in &m.replaces {
                if let Some(rest) = strip_pkg_prefix(import_path, old) {
                    let dir = join_slash(local_dir, rest);
                    if let Some(pkg) = self.dir_pkgs.get(&dir) {
                        return Some(pkg.clone());
                    }
                }
            }
            if let Some(rest) = strip_pkg_prefix(import_path, &m.path) {
                let dir = join_slash(&m.dir, rest);
                if let Some(pkg) = self.dir_pkgs.get(&dir) {
                    return Some(pkg.clone());
                }
            }
        }
        // Fallback for repos without go.mod: direct relative directory match.
        self.dir_pkgs.get(import_path).cloned()
    }

    pub fn default_import_alias(&self, import_path: &str, resolved: Option<&str>) -> String {
        if let Some(pkg_id) = resolved
            && let Some(name) = self.pkg_names.get(pkg_id)
        {
            return name.clone();
        }
        let mut parts = import_path.rsplit('/');
        let last = parts.next().unwrap_or(import_path);
        // Handle Go major version suffixes like `github.com/go-chi/chi/v5` -> `chi`.
        if last.starts_with('v')
            && last.len() >= 2
            && last[1..].bytes().all(|b| b.is_ascii_digit())
            && let Some(prev) = parts.next()
        {
            return prev.to_owned();
        }
        last.to_owned()
    }
}

fn parse_file(path: &Path, language: &Language) -> anyhow::Result<(String, Tree)> {
    let source = fs::read_to_string(path)?;
    let mut parser = Parser::new();
    parser.set_language(language)?;
    let tree = parser.parse(&source, None).context("파싱 실패")?;
    Ok((source, tree))
}

fn strip_pkg_prefix<'a>(import_path: &'a str, prefix: &str) -> Option<&'a str> {
    if import_path == prefix {
        Some("")
    } else {
        import_path
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_prefix('/'))
    }
}

fn join_slash(base: &str, sub: &str) -> String {
    match (base.trim_matches('/'), sub.trim_matches('/')) {
        ("", s) => s.to_owned(),
        (b, "") => b.to_owned(),
        (b, s) => format!("{b}/{s}"),
    }
}

fn rel_slash(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn collect_files(
    root: &Path,
    dir: &Path,
    config: &Config,
    go_paths: &mut Vec<PathBuf>,
    mod_paths: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            eprintln!("WARN: {} 건너뜀: {err}", dir.display());
            return Ok(());
        }
    };
    let mut items = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => items.push(entry.path()),
            Err(err) => eprintln!("WARN: {} 항목 건너뜀: {err}", dir.display()),
        }
    }
    items.sort();
    for path in items {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let meta = match fs::metadata(&path) {
            Ok(meta) => meta,
            Err(err) => {
                eprintln!("WARN: {} 건너뜀: {err}", path.display());
                continue;
            }
        };
        if meta.is_dir() {
            if IGNORED_DIRS.contains(&name) || name.starts_with('.') {
                continue;
            }
            let rel = rel_slash(root, &path);
            if config.excluded(&rel) {
                continue;
            }
            collect_files(root, &path, config, go_paths, mod_paths)?;
        } else if meta.is_file() {
            let rel = rel_slash(root, &path);
            if config.excluded(&rel) {
                continue;
            }
            if name == "go.mod" {
                mod_paths.push(path);
            } else if name.ends_with(".go") {
                go_paths.push(path);
            }
        }
    }
    Ok(())
}

fn parse_go_mod(root: &Path, canon_root: Option<&Path>, path: &Path) -> anyhow::Result<GoModule> {
    let content = fs::read_to_string(path)?;
    let mod_dir = path
        .parent()
        .map(|p| rel_slash(root, p))
        .unwrap_or_default();
    let mut mod_path = None;
    let mut replaces = HashMap::new();
    let mut in_replace = false;
    for raw in content.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line == "module" || line.starts_with("module ") || line.starts_with("module\t") {
            let rest = line["module".len()..].trim();
            let parsed = if let Some(inner) = rest.strip_prefix('"') {
                inner
                    .strip_suffix('"')
                    .filter(|s| !s.is_empty() && !s.contains('"'))
            } else {
                (!rest.is_empty() && rest.split_whitespace().count() == 1).then_some(rest)
            };
            let parsed = parsed.context("잘못된 module 지시문")?;
            if mod_path.replace(parsed.to_owned()).is_some() {
                anyhow::bail!("module 지시문이 중복됨");
            }
        } else if line.starts_with("replace (") || line == "replace(" {
            in_replace = true;
        } else if in_replace && line == ")" {
            in_replace = false;
        } else if let Some(rest) = line
            .strip_prefix("replace ")
            .or_else(|| in_replace.then_some(line))
            && let Some((lhs, rhs)) = rest.split_once("=>")
        {
            let old = lhs
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches('"');
            let new = rhs
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches('"');
            if !old.is_empty() && (new.starts_with('.') || new.starts_with('/')) {
                let target = path.parent().unwrap_or(root).join(new);
                if let Some(canon_root) = canon_root
                    && let Ok(canon_target) = fs::canonicalize(&target)
                    && let Ok(rel) = canon_target.strip_prefix(canon_root)
                {
                    replaces.insert(old.to_owned(), rel.to_string_lossy().replace('\\', "/"));
                } else {
                    let clean = new.trim_start_matches("./");
                    replaces.insert(old.to_owned(), join_slash(&mod_dir, clean));
                }
            }
        }
    }
    Ok(GoModule {
        dir: mod_dir,
        path: mod_path.context("module 지시문 없음")?,
        replaces,
    })
}

fn extract_package_name(root: Node<'_>, src: &str) -> Option<String> {
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if child.kind() == "package_clause" {
            let mut c2 = child.walk();
            for sub in child.children(&mut c2) {
                if sub.kind() == "package_identifier" {
                    return Some(text(sub, src).to_owned());
                }
            }
        }
    }
    None
}

pub(crate) fn text<'a>(node: Node<'_>, src: &'a str) -> &'a str {
    src.get(node.start_byte()..node.end_byte()).unwrap_or("")
}

pub(crate) fn unquote(node: Node<'_>, src: &str) -> Option<String> {
    let raw = text(node, src);
    match node.kind() {
        "interpreted_string_literal" if raw.len() >= 2 => Some(
            raw[1..raw.len() - 1]
                .replace("\\\"", "\"")
                .replace("\\\\", "\\"),
        ),
        "raw_string_literal" if raw.len() >= 2 => Some(raw[1..raw.len() - 1].to_owned()),
        _ => None,
    }
}

pub(crate) fn doc_comment(node: Node<'_>, src: &str) -> Option<String> {
    let mut lines = Vec::new();
    let mut expected_row = node.start_position().row;
    let mut cur = node.prev_sibling();
    while let Some(prev) = cur {
        if prev.kind() != "comment" {
            break;
        }
        if prev.end_position().row + 1 < expected_row {
            break;
        }
        expected_row = prev.start_position().row;
        lines.push(text(prev, src));
        cur = prev.prev_sibling();
    }
    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    let mut joined = String::new();
    for raw in lines {
        let cleaned = raw
            .trim()
            .trim_start_matches("/*")
            .trim_end_matches("*/")
            .trim_start_matches("//")
            .trim();
        if cleaned.is_empty() {
            if !joined.is_empty() {
                break;
            }
            continue;
        }
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(cleaned);
    }
    if joined.is_empty() {
        return None;
    }
    // Keep first sentence up to 160 chars for clean Function.summary.
    let summary = joined
        .split_once(". ")
        .map_or(joined.as_str(), |(first, _)| first);
    let mut out = summary.trim().to_owned();
    if out.len() > 160 {
        let mut end = 160;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    (!out.is_empty()).then_some(out)
}

impl GoFile {
    pub fn function(&self, id: &str, name: &str, node: Node<'_>) -> Function {
        let code = text(node, &self.source).to_owned();
        let line = (node.start_position().row + 1) as u32;
        Function {
            id: id.to_owned(),
            symbol: Some(id.to_owned()),
            krate: self.pkg_id.clone(),
            name: name.to_owned(),
            file: self.file.clone(),
            line,
            summary: doc_comment(node, &self.source),
            keywords: None,
            doc: None,
            hash: body_hash(&code),
            code,
            hub: None,
            note: None,
            lib_trait: None,
            end_line: None,
            unresolved_calls: None,
            indirect_calls: None,
            unindexed_calls: None,
            external_calls: None,
            meta: None,
            partial: None,
            sem_hash: None,
            sem_lines: None,
            dep_hash: None,
            signature: None,
            metrics: None,
        }
    }
}

pub(crate) fn packages(project: &Project) -> BTreeMap<String, Vec<usize>> {
    let mut by_pkg: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, f) in project.files.iter().enumerate() {
        by_pkg.entry(f.pkg_id.clone()).or_default().push(idx);
    }
    by_pkg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_go_mod_rejects_duplicate_and_malformed_module_directives() {
        let dir = std::env::temp_dir().join(format!("atlas-gomod-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mod_file = dir.join("go.mod");
        for bad in [
            "module example.com/a\nmodule example.com/b\n",
            "module\n",
            "module example.com/a extra\n",
            "module \"\"\n",
        ] {
            fs::write(&mod_file, bad).unwrap();
            assert!(parse_go_mod(&dir, None, &mod_file).is_err(), "{bad:?}");
        }
        fs::write(&mod_file, "module \"example.com/ok\"\n").unwrap();
        let ok = parse_go_mod(&dir, None, &mod_file).unwrap();
        assert_eq!(ok.path, "example.com/ok");
        let _ = fs::remove_dir_all(&dir);
    }
}
