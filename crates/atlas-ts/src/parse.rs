pub(crate) use crate::ast::{Node, children, items, kind, name, start};
use atlas_common::{config::Config, par};
use atlas_model::{hash::body_hash, schema::Function};
use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

const EXTENSIONS: [&str; 8] = ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];

pub(crate) struct Module {
    pub id: String,
    pub file: String,
    pub package: String,
    pub ast: Node,
    source: String,
    docs: BTreeMap<usize, String>,
    lines: Vec<usize>,
}

#[derive(Default)]
pub(crate) struct Project {
    pub modules: Vec<Module>,
    pub typescript: bool,
    pub entries: Vec<String>,
    files: BTreeMap<String, String>,
    base: String,
    aliases: Vec<(String, Vec<String>)>,
}

/// A source file the walk found, read and parsed later on a worker thread.
struct Source {
    path: PathBuf,
    id: String,
    file: String,
    package: String,
    size: usize,
}

impl Project {
    pub fn load(root: &Path, repo: &str, config: &Config) -> anyhow::Result<Self> {
        let mut project = Self::default();
        let mut sources = Vec::new();
        let walked = project.walk(root, "", repo, None, config, &mut sources);
        separate(&mut sources)?;
        project.files = sources
            .iter()
            .map(|s| (s.file.clone(), s.id.clone()))
            .collect();
        // The first file that fails in walk order wins, then a failure of the walk itself, which
        // stopped after every file it found.
        let modules = par::map(sources.len(), |i| sources[i].size, |i| sources[i].load());
        project.modules = modules.into_iter().collect::<anyhow::Result<_>>()?;
        walked?;
        project.modules.sort_by(|a, b| a.file.cmp(&b.file));
        if let Ok(source) = fs::read_to_string(root.join("tsconfig.json")) {
            // An object expression accepts JSONC comments and trailing commas.
            let ast = parse(&format!("({source}\n)"), SourceType::mjs()).0;
            let compiler = property(
                &ast["body"][0]["expression"]["expression"],
                "compilerOptions",
            );
            project.base = name(property(compiler, "baseUrl")).into();
            for alias in items(&property(compiler, "paths")["properties"]) {
                let paths = items(&alias["value"]["elements"])
                    .map(name)
                    .map(str::to_owned)
                    .collect();
                project.aliases.push((name(&alias["key"]).into(), paths));
            }
            project.aliases.sort_by_key(|(key, _)| {
                (
                    key.contains('*'),
                    std::cmp::Reverse(key.find('*').unwrap_or(key.len())),
                )
            });
        }
        project.entries = project
            .entries
            .iter()
            .filter_map(|p| project.probe(p))
            .collect();
        Ok(project)
    }

    fn walk(
        &mut self,
        root: &Path,
        dir: &str,
        repo: &str,
        package: Option<&str>,
        config: &Config,
        sources: &mut Vec<Source>,
    ) -> anyhow::Result<()> {
        let entries: Vec<_> = fs::read_dir(root.join(dir))?.collect();
        let manifest: serde_json::Value = entries
            .iter()
            .flatten()
            .any(|e| e.file_name().eq_ignore_ascii_case("package.json"))
            .then(|| fs::read_to_string(root.join(dir).join("package.json")).ok())
            .flatten()
            .and_then(|source| serde_json::from_str(&source).ok())
            .unwrap_or_default();
        let package = manifest["name"].as_str().or(package);
        let bin = &manifest["bin"];
        let bins = bin.as_object().into_iter().flat_map(|o| o.values());
        let paths = [&manifest["main"], bin].into_iter().chain(bins);
        self.entries.extend(
            paths
                .filter_map(|p| p.as_str())
                .map(|p| format!("{dir}{p}")),
        );
        for entry in entries {
            let entry = entry?;
            let filename = entry.file_name();
            let filename = filename.to_string_lossy();
            let file = format!("{dir}{filename}");
            let skip = [
                ".git",
                "node_modules",
                "dist",
                "build",
                "out",
                ".next",
                "coverage",
                "target",
            ];
            if config.excluded(&file) || skip.contains(&filename.as_ref()) {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                self.walk(root, &format!("{file}/"), repo, package, config, sources)?;
            } else if kind.is_file()
                && EXTENSIONS.contains(&extension(&file))
                && ![".d.ts", ".d.mts", ".d.cts", ".min.js"]
                    .iter()
                    .any(|s| file.ends_with(s))
            {
                let id = file.rsplit_once('.').unwrap().0.to_owned();
                let package = package.unwrap_or(dir.split_once('/').map_or(repo, |(top, _)| top));
                self.typescript |= EXTENSIONS[..4].contains(&extension(&file));
                sources.push(Source {
                    path: entry.path(),
                    id,
                    file,
                    package: package.into(),
                    size: entry.metadata().map_or(0, |m| m.len() as usize),
                });
            }
        }
        Ok(())
    }

    fn probe(&self, path: &str) -> Option<String> {
        let mut components = Vec::new();
        for part in path.split('/') {
            match part {
                "." | "" => {}
                ".." => {
                    components.pop()?;
                }
                _ => components.push(part),
            }
        }
        let path = components.join("/");
        if let Some(id) = self.files.get(&path) {
            return Some(id.clone());
        }
        if let Some((stem, ext)) = path.rsplit_once('.') {
            let aliases: &[&str] = match ext {
                "js" | "jsx" => &["ts", "tsx"],
                "mjs" => &["mts"],
                "cjs" => &["cts"],
                _ => &[],
            };
            if let Some(id) = self.with_extension(stem, aliases) {
                return Some(id);
            }
        }
        self.with_extension(&path, &EXTENSIONS)
            .or_else(|| self.with_extension(&format!("{path}/index"), &EXTENSIONS))
    }

    fn with_extension(&self, stem: &str, extensions: &[&str]) -> Option<String> {
        extensions
            .iter()
            .find_map(|ext| self.files.get(&format!("{stem}.{ext}")))
            .cloned()
    }

    pub fn resolve(&self, file: &str, spec: &str) -> Option<String> {
        if spec.starts_with("./") || spec.starts_with("../") {
            let dir = file.rsplit_once('/').map_or("", |(dir, _)| dir);
            return self.probe(&format!("{dir}/{spec}"));
        }
        for (pattern, paths) in &self.aliases {
            let key = match pattern.split_once('*') {
                Some((head, tail)) => spec.strip_prefix(head).and_then(|s| s.strip_suffix(tail)),
                None => (pattern == spec).then_some(""),
            };
            if let Some(key) = key {
                for path in paths {
                    let path = path.replace('*', key);
                    if let Some(id) = self.probe(&format!("{}/{path}", self.base)) {
                        return Some(id);
                    }
                }
            }
        }
        self.probe(&format!("{}/{spec}", self.base))
    }
}

/// Files that share a stem (`u.ts`, `u.js`) go by their full names. Such a name can be the stem of
/// one more file (`u.ts.js`), so repeat until every id is its own.
fn separate(sources: &mut [Source]) -> anyhow::Result<()> {
    loop {
        let mut shared: BTreeMap<String, usize> = BTreeMap::new();
        for source in sources.iter() {
            *shared.entry(source.id.clone()).or_default() += 1;
        }
        shared.retain(|_, count| *count > 1);
        if shared.is_empty() {
            return Ok(());
        }
        let mut changed = false;
        for source in sources.iter_mut() {
            if shared.contains_key(&source.id) && source.id != source.file {
                source.id.clone_from(&source.file);
                changed = true;
            }
        }
        if !changed {
            let dup = shared.keys().next().expect("non-empty shared map");
            anyhow::bail!("중복된 파일 경로로 모듈을 구분할 수 없음: {dup}");
        }
    }
}

impl Source {
    fn load(&self) -> anyhow::Result<Module> {
        let source = fs::read_to_string(&self.path)?;
        let (ast, docs) = parse(&source, SourceType::from_path(&self.file)?);
        let lines = source.match_indices('\n').map(|(i, _)| i + 1).collect();
        Ok(Module {
            id: self.id.clone(),
            file: self.file.clone(),
            package: self.package.clone(),
            ast,
            source,
            docs,
            lines,
        })
    }
}

/// The lowered tree and the JSDoc summaries by the start of the node each is attached to. The
/// allocator, and every oxc node with it, is dropped on return.
fn parse(source: &str, kind: SourceType) -> (Node, BTreeMap<usize, String>) {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, kind).parse();
    let mut docs = BTreeMap::new();
    for c in parsed.program.comments.iter().filter(|c| c.is_jsdoc()) {
        let text = &source[c.span.start as usize + 3..c.span.end as usize - 2];
        let lines = text
            .lines()
            .map(|l| l.trim().trim_start_matches('*').trim());
        if let Some(first) = lines
            .filter(|l| !l.is_empty())
            .find(|l| !l.starts_with('@'))
        {
            docs.insert(c.attached_to as usize, first.into());
        }
    }
    (crate::ast::program(&parsed.program), docs)
}

impl Module {
    pub fn line(&self, offset: usize) -> u32 {
        self.lines.partition_point(|start| *start <= offset) as u32 + 1
    }

    pub fn function(&self, id: &str, node: &Node, doc: usize) -> Function {
        let pos = start(node);
        let end = node.end as usize;
        let code = &self.source[pos..end];
        let summary = self.docs.get(&doc).or(self.docs.get(&pos)).cloned();
        Function {
            id: id.into(),
            symbol: Some(id.into()),
            krate: self.package.clone(),
            name: id.split_once("::").unwrap().1.into(),
            file: self.file.clone(),
            line: self.line(pos),
            summary,
            code: code.into(),
            hash: body_hash(code),
            doc: None,
            keywords: None,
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

fn extension(file: &str) -> &str {
    file.rsplit_once('.').map_or("", |(_, ext)| ext)
}

fn property<'a>(n: &'a Node, key: &str) -> &'a Node {
    items(&n["properties"])
        .find(|p| name(&p["key"]) == key)
        .map_or(&crate::ast::NULL, |p| &p["value"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_rejects_duplicate_lossy_paths_without_looping() {
        let mut sources = vec![
            Source {
                path: PathBuf::from("a"),
                id: "u\u{fffd}".into(),
                file: "u\u{fffd}.ts".into(),
                package: "pkg".into(),
                size: 1,
            },
            Source {
                path: PathBuf::from("b"),
                id: "u\u{fffd}".into(),
                file: "u\u{fffd}.ts".into(),
                package: "pkg".into(),
                size: 1,
            },
        ];
        assert!(separate(&mut sources).is_err());
    }
}
