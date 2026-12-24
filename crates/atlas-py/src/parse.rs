use anyhow::Context;
use atlas_common::config::Config;
use atlas_model::{hash::body_hash, schema::Function};
use ruff_python_ast::{self as ast, Expr, Stmt};
use std::{collections::HashMap, fmt::Display, fs, path::Path};

pub(crate) struct Module {
    /// The dotted name an import uses.
    pub name: String,
    /// What the ids and the index go by: `name`, unless another file has that name (`separate`).
    pub key: String,
    pub file: String,
    pub source: String,
    pub ast: ast::ModModule,
    pub is_package: bool,
    lines: Vec<usize>,
}

pub(crate) fn discover(root: &Path, config: &Config) -> anyhow::Result<Vec<Module>> {
    fn walk(
        root: &Path,
        dir: &str,
        config: &Config,
        files: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        let path = root.join(dir);
        for entry in fs::read_dir(&path).with_context(|| format!("reading {}", path.display()))? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    eprintln!("WARN: {} 항목 건너뜀: {err}", path.display());
                    continue;
                }
            };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let rel = format!("{dir}{name}");
            let skipped = [
                ".git",
                ".venv",
                "venv",
                "__pycache__",
                "build",
                "dist",
                "node_modules",
            ];
            if config.excluded(&rel) || skipped.contains(&name.as_ref()) {
                continue;
            }
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(err) => {
                    eprintln!("WARN: {rel} 건너뜀: {err}");
                    continue;
                }
            };
            if kind.is_dir() {
                if let Err(err) = walk(root, &format!("{rel}/"), config, files) {
                    eprintln!("WARN: {rel} 건너뜀: {err:#}");
                }
            } else if kind.is_file() && rel.ends_with(".py") {
                files.push(rel);
            }
        }
        Ok(())
    }

    let mut files = Vec::new();
    walk(root, "", config, &mut files)?;
    files.sort();
    let src_layout = files.iter().any(|file| {
        file.strip_prefix("src/")
            .and_then(|tail| tail.split_once('/'))
            .is_some_and(|(_, tail)| tail == "__init__.py")
    });
    let src_prefix = if src_layout { "src/" } else { "" };
    let modules = atlas_common::par::map(files.len(), |_| 1, |i| load(root, &files[i], src_prefix));
    // The warnings in path order, as one thread reading them would print them.
    let mut modules = modules
        .into_iter()
        .filter_map(|module| module.map_err(|warn| eprintln!("{warn}")).ok())
        .collect::<Vec<_>>();
    separate(&mut modules);
    Ok(modules)
}

/// Of the files with one dotted name, the one an import finds keeps it: never a path with a dot in
/// it (`a.b.py`), and `foo/__init__.py` before `foo.py`. The others go by their path, whose slash
/// no dotted name has.
fn separate(modules: &mut [Module]) {
    let rank = |m: &Module| (m.file.matches('.').count() == 1, m.is_package);
    let mut owners: HashMap<String, usize> = HashMap::new();
    for (i, module) in modules.iter().enumerate() {
        let owner = owners.entry(module.name.clone()).or_insert(i);
        if rank(module) >= rank(&modules[*owner]) {
            *owner = i;
        }
    }
    for (i, module) in modules.iter_mut().enumerate() {
        if owners[&module.name] != i {
            module.key = format!("./{}", module.file);
        }
    }
}

/// Read and parse one file; the error is the warning to print when it is left out.
fn load(root: &Path, file: &str, src_prefix: &str) -> Result<Module, String> {
    let path = file.strip_prefix(src_prefix).unwrap_or(file);
    let is_package = path == "__init__.py" || path.ends_with("/__init__.py");
    let stem = path.strip_suffix(".py").expect("Python path");
    let name = stem
        .strip_suffix("/__init__")
        .unwrap_or(stem)
        .replace('/', ".");
    let bytes =
        fs::read(root.join(file)).map_err(|err| format!("WARN: {file} 읽기 건너뜀: {err}"))?;
    let source = String::from_utf8(bytes)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned());
    let ast = ruff_python_parser::parse_module(&source)
        .map_err(|err| format!("WARN: {file} 파싱 건너뜀: {err}"))?
        .into_syntax();
    let lines = source
        .match_indices('\n')
        .map(|(offset, _)| offset + 1)
        .collect();
    Ok(Module {
        key: name.clone(),
        name,
        file: file.to_owned(),
        source,
        ast,
        is_package,
        lines,
    })
}

impl Module {
    pub(crate) fn id(&self, qual: impl Display) -> String {
        format!("{}::{qual}", self.key)
    }

    pub(crate) fn package(&self) -> &str {
        self.name.split('.').next().unwrap_or(&self.name)
    }

    pub(crate) fn line(&self, offset: usize) -> u32 {
        self.lines.partition_point(|start| *start <= offset) as u32 + 1
    }

    pub(crate) fn function(&self, name: &str, start: usize, end: usize, body: &[Stmt]) -> Function {
        let code = &self.source[start..end];
        let doc = match body.first() {
            Some(Stmt::Expr(stmt)) => literal(&stmt.value).unwrap_or_default(),
            _ => "",
        };
        let paragraph: Vec<_> = doc
            .trim()
            .lines()
            .map(str::trim)
            .take_while(|line| !line.is_empty())
            .collect();
        let id = self.id(name);
        Function {
            id: id.clone(),
            name: name.into(),
            krate: self.package().into(),
            file: self.file.clone(),
            line: self.line(start),
            summary: paragraph.first().map(|line| (*line).into()),
            doc: (paragraph.len() > 1).then(|| paragraph.join("\n")),
            hash: body_hash(code),
            code: code.into(),
            symbol: Some(id),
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

    pub(crate) fn imports(&self, stmt: &Stmt) -> Vec<Import> {
        let (base, names) = match stmt {
            Stmt::Import(stmt) => (None, &stmt.names),
            Stmt::ImportFrom(stmt) => {
                let mut parts: Vec<_> = self.name.split('.').collect();
                if stmt.level > 0 {
                    let up = stmt.level as usize - usize::from(self.is_package);
                    parts.truncate(parts.len().saturating_sub(up));
                } else {
                    parts.clear();
                }
                if let Some(module) = &stmt.module {
                    parts.push(module.as_str());
                }
                (Some(parts.join(".")), &stmt.names)
            }
            _ => return Vec::new(),
        };
        names
            .iter()
            .map(|alias| {
                let path = alias.name.as_str();
                let root = path.split('.').next().unwrap_or(path);
                let alias_name = alias.asname.as_ref().map(ast::Identifier::as_str);
                let module =
                    base.as_deref()
                        .unwrap_or(if alias_name.is_some() { path } else { root });
                Import {
                    name: alias_name.unwrap_or(root).into(),
                    module: module.into(),
                    attr: base.as_ref().map(|_| path.into()),
                }
            })
            .collect()
    }
}

#[derive(Clone)]
pub(crate) struct Import {
    pub name: String,
    pub module: String,
    pub attr: Option<String>,
}

pub(crate) fn literal(expr: &Expr) -> Option<&str> {
    Some(expr.as_string_literal_expr()?.value.to_str())
}

pub(crate) fn path(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Name(name) => Some(name.id.to_string()),
        Expr::Attribute(attr) => Some(format!("{}.{}", path(&attr.value)?, attr.attr)),
        _ => None,
    }
}
