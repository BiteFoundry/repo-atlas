use atlas_common::config::Config;
use atlas_model::{hash::body_hash, schema::Function};
use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;
use serde::Deserialize;
use std::{collections::BTreeMap, fs, path::Path};

pub(crate) type Node = serde_json::Value;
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

impl Project {
    pub fn load(root: &Path, repo: &str, config: &Config) -> anyhow::Result<Self> {
        let mut project = Self::default();
        project.walk(root, "", repo, None, config)?;
        project.modules.sort_by(|a, b| a.file.cmp(&b.file));
        if let Ok(source) = fs::read_to_string(root.join("tsconfig.json")) {
            // An object expression accepts JSONC comments and trailing commas.
            let ast = parse(&format!("({source}\n)"), SourceType::mjs())?.0;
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
    ) -> anyhow::Result<()> {
        let manifest: Node = fs::read_to_string(root.join(dir).join("package.json"))
            .ok()
            .and_then(|source| serde_json::from_str(&source).ok())
            .unwrap_or_default();
        let package = manifest["name"].as_str().or(package);
        let bin = &manifest["bin"];
        for entry in [&manifest["main"], bin]
            .into_iter()
            .chain(children_values(bin))
        {
            if let Some(path) = entry.as_str() {
                self.entries.push(format!("{dir}{path}"));
            }
        }
        for entry in fs::read_dir(root.join(dir))? {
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
                self.walk(root, &format!("{file}/"), repo, package, config)?;
            } else if kind.is_file()
                && EXTENSIONS.contains(&extension(&file))
                && ![".d.ts", ".d.mts", ".d.cts", ".min.js"]
                    .iter()
                    .any(|s| file.ends_with(s))
            {
                let source = fs::read_to_string(entry.path())?;
                let (ast, docs) = parse(&source, SourceType::from_path(&file)?)?;
                let id = file.rsplit_once('.').unwrap().0.to_owned();
                let package = package.unwrap_or(dir.split_once('/').map_or(repo, |(top, _)| top));
                let lines = source.match_indices('\n').map(|(i, _)| i + 1).collect();
                self.typescript |= EXTENSIONS[..4].contains(&extension(&file));
                self.files.insert(file.clone(), id.clone());
                self.modules.push(Module {
                    id,
                    file,
                    package: package.into(),
                    ast,
                    source,
                    docs,
                    lines,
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

fn parse(source: &str, kind: SourceType) -> anyhow::Result<(Node, BTreeMap<usize, String>)> {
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
    let json = parsed.program.to_estree_json(true, false);
    let node =
        deserialize_estree(&json).or_else(|_| deserialize_estree(&sanitize_surrogates(&json)))?;
    Ok((node, docs))
}

fn deserialize_estree(json: &str) -> Result<Node, serde_json::Error> {
    let mut deserializer = serde_json::Deserializer::from_str(json);
    deserializer.disable_recursion_limit();
    Node::deserialize(&mut deserializer)
}

/// Replace unpaired UTF-16 surrogate escapes (`\uD800`..`\uDFFF`) emitted from JS string literals
/// with `\uFFFD` so `serde_json` accepts valid ESTree JSON.
fn sanitize_surrogates(input: &str) -> String {
    let b = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let hex4 = |p: usize| -> Option<u16> {
        let s = input.get(p..p + 4)?;
        u16::from_str_radix(s, 16).ok()
    };
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            if b[i + 1] == b'u'
                && let Some(code) = hex4(i + 2)
            {
                if (0xD800..=0xDBFF).contains(&code) {
                    if b.get(i + 6..i + 8) == Some(b"\\u")
                        && let Some(low) = hex4(i + 8)
                        && (0xDC00..=0xDFFF).contains(&low)
                    {
                        out.push_str(&input[i..i + 12]);
                        i += 12;
                        continue;
                    }
                    out.push_str("\\uFFFD");
                    i += 6;
                    continue;
                }
                if (0xDC00..=0xDFFF).contains(&code) {
                    out.push_str("\\uFFFD");
                    i += 6;
                    continue;
                }
            }
            let ch_len = input[i + 1..].chars().next().map_or(0, char::len_utf8);
            out.push_str(&input[i..i + 1 + ch_len]);
            i += 1 + ch_len;
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

impl Module {
    pub fn line(&self, offset: usize) -> u32 {
        self.lines.partition_point(|start| *start <= offset) as u32 + 1
    }

    pub fn function(&self, id: &str, node: &Node, doc: usize) -> Function {
        let pos = start(node);
        let end = node["end"].as_u64().unwrap_or_default() as usize;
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

pub(crate) fn start(n: &Node) -> usize {
    n["start"].as_u64().unwrap_or_default() as usize
}
pub(crate) fn kind(n: &Node) -> &str {
    n["type"].as_str().unwrap_or("")
}
pub(crate) fn name(n: &Node) -> &str {
    n["name"].as_str().or(n["value"].as_str()).unwrap_or("")
}
pub(crate) fn items(n: &Node) -> impl Iterator<Item = &Node> + Clone {
    n.as_array().into_iter().flatten()
}
fn children_values(n: &Node) -> impl Iterator<Item = &Node> {
    n.as_object().into_iter().flat_map(|o| o.values())
}

pub(crate) fn children(n: &Node) -> impl Iterator<Item = &Node> {
    children_values(n)
        .flat_map(|n| n.as_array().map_or(std::slice::from_ref(n), Vec::as_slice))
        .filter(|n| !kind(n).is_empty())
}

fn extension(file: &str) -> &str {
    file.rsplit_once('.').map_or("", |(_, ext)| ext)
}
fn property<'a>(n: &'a Node, key: &str) -> &'a Node {
    items(&n["properties"])
        .find(|p| name(&p["key"]) == key)
        .map_or(&Node::Null, |p| &p["value"])
}
