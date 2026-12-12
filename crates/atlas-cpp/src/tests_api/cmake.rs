use crate::parse::Scope;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------------------------
// what CMake says: installed targets and headers, ctest's tests

#[derive(Debug, Clone, Default)]
pub struct ProjectTarget {
    pub name: String,
    pub executable: bool,
    pub installed: bool,
    /// the files the build makes, absolute
    pub artifacts: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct CTest {
    pub name: String,
    /// the program, absolute
    pub program: PathBuf,
}

/// The parts of the CMake File API reply and of `CTestTestfile.cmake` C2-2 reads.
#[derive(Debug, Clone, Default)]
pub struct Project {
    /// a File API reply was read
    pub file_api: bool,
    pub targets: Vec<ProjectTarget>,
    /// `install(FILES)` and `install(DIRECTORY)`: files and folders relative to the repository
    pub installed_files: BTreeSet<String>,
    pub installed_dirs: Vec<String>,
    /// the project has install rules of any kind
    pub installs: bool,
    pub ctests: Vec<CTest>,
}

impl Project {
    /// Reads `build`'s File API reply and its ctest tests. Anything missing
    /// leaves its part empty.
    pub fn read(build: Option<&Path>, scope: &Scope) -> Self {
        let mut p = Self::default();
        let Some(build) = build else { return p };
        p.read_file_api(build, scope);
        p.read_ctest(build, 0);
        p
    }

    fn read_file_api(&mut self, build: &Path, scope: &Scope) -> Option<()> {
        let reply = build.join(".cmake/api/v1/reply");
        let mut index: Vec<PathBuf> = std::fs::read_dir(&reply)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("index-") && n.ends_with(".json"))
            })
            .collect();
        index.sort();
        let read = |p: &Path| -> Option<serde_json::Value> {
            serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
        };
        let ix = read(&index.pop()?)?;
        let cm = read(&reply.join(ix["reply"]["codemodel-v2"]["jsonFile"].as_str()?))?;
        let source = PathBuf::from(cm["paths"]["source"].as_str().unwrap_or("."));
        let build_root = PathBuf::from(cm["paths"]["build"].as_str().unwrap_or("."));
        let config = cm["configurations"].as_array()?.first()?;
        self.file_api = true;
        for t in config["targets"].as_array().into_iter().flatten() {
            let Some(t) = t["jsonFile"].as_str().and_then(|f| read(&reply.join(f))) else {
                continue;
            };
            self.add_target(&t, &build_root, scope);
        }
        for d in config["directories"].as_array().into_iter().flatten() {
            let Some(d) = d["jsonFile"].as_str().and_then(|f| read(&reply.join(f))) else {
                continue;
            };
            for i in d["installers"].as_array().into_iter().flatten() {
                self.installs = true;
                let kind = i["type"].as_str().unwrap_or("");
                for path in i["paths"].as_array().into_iter().flatten() {
                    let from = path
                        .as_str()
                        .or_else(|| path["from"].as_str())
                        .unwrap_or("");
                    let Some(r) = install_path(from, kind, &source, &build_root, scope) else {
                        continue;
                    };
                    match kind {
                        "file" => {
                            self.installed_files.insert(r);
                        }
                        "directory" => self.installed_dirs.push(format!("{r}/")),
                        _ => {}
                    }
                }
            }
        }
        Some(())
    }

    fn add_target(&mut self, t: &serde_json::Value, build_root: &Path, scope: &Scope) {
        let artifacts = t["artifacts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a["path"].as_str())
            .map(|a| {
                let a = Path::new(a);
                let a = if a.is_absolute() {
                    a.to_path_buf()
                } else {
                    build_root.join(a)
                };
                scope.normalize(&a)
            })
            .collect();
        let installed = t.get("install").is_some();
        self.installs |= installed;
        self.targets.push(ProjectTarget {
            name: t["name"].as_str().unwrap_or("").to_string(),
            executable: t["type"].as_str() == Some("EXECUTABLE"),
            installed,
            artifacts,
        });
    }

    /// The `add_test` lines of `CTestTestfile.cmake` and of the folders it names (`subdirs`).
    /// Read from the file rather than from `ctest --show-only`, which leaves out the command of a
    /// program not built yet.
    fn read_ctest(&mut self, dir: &Path, depth: usize) {
        let Ok(text) = std::fs::read_to_string(dir.join("CTestTestfile.cmake")) else {
            return;
        };
        for line in text.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("add_test(") {
                let words = cmake_words(rest);
                if let (Some(name), Some(program)) = (words.first(), words.get(1)) {
                    let mut program = PathBuf::from(program);
                    // `add_test(name prog)` (the old form) names a file in this folder (C3-5)
                    if program.is_relative() && program.components().count() == 1 {
                        program = dir.join(program);
                    }
                    self.ctests.push(CTest {
                        name: name.clone(),
                        program: crate::paths::normalize_path(&program, false),
                    });
                }
            } else if let Some(rest) = line.strip_prefix("subdirs(")
                && depth < 32
            {
                for sub in cmake_words(rest) {
                    self.read_ctest(&dir.join(sub), depth + 1);
                }
            }
        }
    }

    /// What [`Project::public`] takes, as files and folders ending in `/` (C3-5, for
    /// [`Scope::public`]).
    pub fn public_paths(&self) -> Vec<String> {
        if self.file_api && self.installs {
            let mut out: Vec<String> = self.installed_files.iter().cloned().collect();
            out.extend(self.installed_dirs.iter().cloned());
            out
        } else {
            vec!["include/".into()]
        }
    }

    /// A header the project installs, or one under `include/` when it has no install rules.
    pub(super) fn public(&self, file: &str) -> bool {
        if self.file_api && self.installs {
            self.installed_files.contains(file)
                || self
                    .installed_dirs
                    .iter()
                    .any(|d| file.starts_with(d.as_str()))
        } else {
            file.starts_with("include/")
        }
    }
}

fn install_path(
    from: &str,
    kind: &str,
    source: &Path,
    build_root: &Path,
    scope: &Scope,
) -> Option<String> {
    let p = Path::new(from);
    let p = if p.is_absolute() {
        p.to_path_buf()
    } else {
        source.join(p)
    };
    scope.relative(&p).or_else(|| {
        let sub = crate::paths::relative_to(build_root, &p)?;
        let source = scope.root.join(sub);
        match kind {
            "file" if scope.exists(&source) => (),
            "directory" if source.is_dir() => (),
            _ => return None,
        }
        scope.relative(&source)
    })
}

/// The arguments of a CMake command line up to its `)`: `[=[x]=]`, `"x"` and bare words.
fn cmake_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b')' => break,
            c if c.is_ascii_whitespace() => i += 1,
            b'"' => {
                let (word, next) = quoted_word(b, i);
                out.push(word);
                i = next;
            }
            b'[' if s[i..].starts_with("[=[") || s[i..].starts_with("[[") => {
                let eq = s[i + 1..].bytes().take_while(|&c| c == b'=').count();
                let open = 2 + eq;
                let close = format!("]{}]", "=".repeat(eq));
                let body = &s[i + open..];
                let end = body.find(&close).unwrap_or(body.len());
                out.push(body[..end].to_string());
                i += open + end + close.len();
            }
            _ => {
                let start = i;
                while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b')' {
                    i += 1;
                }
                out.push(s[start..i].to_string());
            }
        }
    }
    out
}

fn quoted_word(b: &[u8], mut i: usize) -> (String, usize) {
    let mut w = Vec::new();
    i += 1;
    while i < b.len() && b[i] != b'"' {
        if b[i] == b'\\' && i + 1 < b.len() {
            i += 1;
        }
        w.push(b[i]);
        i += 1;
    }
    i += 1;
    (String::from_utf8_lossy(&w).into_owned(), i)
}
