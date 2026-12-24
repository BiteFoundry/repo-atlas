//! Compilation database path mapping and command-line dialects.
use std::io;
use std::path::{Path, PathBuf};

/// Ordered prefix rewrites (`from=to`), longest prefix first.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PathMap {
    pub rules: Vec<(String, String)>,
}

impl PathMap {
    pub fn parse(specs: &[String]) -> io::Result<Self> {
        let mut rules = Vec::with_capacity(specs.len());
        for raw in specs {
            let Some((from, to)) = raw.split_once('=') else {
                return Err(io::Error::other(format!(
                    "--path-map은 from=to 형식이어야 함: {raw}"
                )));
            };
            let from = from.replace('\\', "/").trim_end_matches('/').to_string();
            let to = to.replace('\\', "/").trim_end_matches('/').to_string();
            if from.is_empty() {
                return Err(io::Error::other(format!(
                    "--path-map의 from 접두사가 비어 있음: {raw}"
                )));
            }
            rules.push((from, to));
        }
        rules.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
        Ok(Self { rules })
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn apply_str(&self, raw: &str) -> String {
        if self.rules.is_empty() {
            return raw.to_string();
        }
        let norm = raw.replace('\\', "/");
        for (from, to) in &self.rules {
            if let Some(rest) = strip_prefix_path(&norm, from) {
                return if rest.is_empty() {
                    to.clone()
                } else {
                    format!("{to}/{rest}")
                };
            }
        }
        raw.to_string()
    }

    pub fn apply_path(&self, path: &Path) -> PathBuf {
        if self.rules.is_empty() {
            return path.to_path_buf();
        }
        PathBuf::from(self.apply_str(&path.to_string_lossy()))
    }
}

fn strip_prefix_path<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    #[cfg(windows)]
    let matched = path
        .get(..prefix.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(prefix));
    #[cfg(not(windows))]
    let matched = path.starts_with(prefix);
    if !matched {
        return None;
    }
    let rest = &path[prefix.len()..];
    if rest.is_empty() {
        Some("")
    } else {
        rest.strip_prefix('/')
    }
}

/// Splits a `command` string as a POSIX shell would for plain words, quotes and backslashes.
pub fn split_command(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut chars = s.chars();
    let (mut single, mut double) = (false, false);
    while let Some(c) = chars.next() {
        match c {
            '\'' if !double => {
                single = !single;
                has = true;
            }
            '"' if !single => {
                double = !double;
                has = true;
            }
            '\\' if !single => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    has = true;
                }
            }
            c if c.is_whitespace() && !single && !double => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// How a `command` string is split into words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    /// as a POSIX shell: [`split_command`]
    Gnu,
    /// as Windows programs split their command line: [`split_windows`]
    Windows,
}

/// Prefer the compiler's explicit path dialect. A bare, ambiguous compiler name
/// uses the host convention, as in clang's JSON compilation database.
pub fn command_syntax(command: &str) -> Syntax {
    let compiler = first_word(command);
    if cfg!(windows) && !windows_word(compiler) && posix_quoted_path(command) {
        return Syntax::Gnu;
    }
    compiler_syntax(compiler)
}

/// A standalone single-quoted path, or a single-quoted include directory, is
/// POSIX quoting. Ignore apostrophes inside Windows double-quoted arguments.
fn posix_quoted_path(command: &str) -> bool {
    command.split('"').step_by(2).any(|part| {
        part.split_whitespace().any(|word| {
            let path = word.strip_prefix("-I").unwrap_or(word);
            path.starts_with('\'') && path.contains(['/', '\\'])
        })
    })
}

pub fn compiler_syntax(compiler: &str) -> Syntax {
    if windows_word(compiler) || (cfg!(windows) && !compiler.starts_with('/')) {
        Syntax::Windows
    } else {
        Syntax::Gnu
    }
}

fn first_word(s: &str) -> &str {
    let s = s.trim_start();
    if let Some(quote @ ('"' | '\'')) = s.chars().next() {
        return s[1..].split(quote).next().unwrap_or("");
    }
    s.split(char::is_whitespace).next().unwrap_or("")
}

fn windows_word(w: &str) -> bool {
    w.starts_with("//")
        || matches!(w.as_bytes(), [drive, b':', b'/', ..] if drive.is_ascii_alphabetic())
        || w.contains('\\')
        || w.to_ascii_lowercase().ends_with(".exe")
        || is_cl(w)
}

/// The compiler's name without folder and `.exe`, lower case.
pub fn compiler_name(w: &str) -> String {
    let name = w
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(w)
        .to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// `cl` or `clang-cl` (`clang-cl-18`): a compiler that takes MSVC options.
pub fn is_cl(w: &str) -> bool {
    let n = compiler_name(w);
    n == "cl" || n.starts_with("clang-cl")
}

/// Splits a command line as Windows programs do (the rules of the Microsoft C runtime that clang
/// follows): spaces outside `"…"` separate words, `\` is a plain character except before `"`,
/// `2n` of them before `"` are `n` and the quote opens or closes, `2n + 1` are `n` and a `"`, and
/// `""` inside quotes is a `"`.
pub fn split_windows(s: &str) -> Vec<String> {
    let c: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut has, mut quoted) = (false, false);
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '\\' => {
                let k = c[i..].iter().take_while(|&&x| x == '\\').count();
                if c.get(i + k) == Some(&'"') {
                    cur.extend(std::iter::repeat_n('\\', k / 2));
                    if k % 2 == 1 {
                        cur.push('"');
                        i += k + 1;
                    } else {
                        i += k;
                    }
                } else {
                    cur.extend(std::iter::repeat_n('\\', k));
                    i += k;
                }
                has = true;
            }
            '"' => {
                if quoted && c.get(i + 1) == Some(&'"') {
                    cur.push('"');
                    i += 2;
                } else {
                    quoted = !quoted;
                    i += 1;
                }
                has = true;
            }
            x if x.is_whitespace() && !quoted => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
                i += 1;
            }
            x => {
                cur.push(x);
                has = true;
                i += 1;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// The words of a response file: UTF-8 (with or without a byte order mark) or UTF-16 with its
/// mark, as MSVC tools write them.
fn read_response(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if let Some(b) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| u16::from_le_bytes(*p))
            .collect();
        return String::from_utf16(&units).ok();
    }
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    String::from_utf8(b.to_vec()).ok()
}

/// The arguments with every `@file` (relative to the command's folder) replaced by the words in
/// it, as compilers do; libclang does not. A response file that is not there (CMake can name one
/// that only the build writes) is left out.
pub fn expand_response_files(args: Vec<String>, dir: &Path, syntax: Syntax) -> Vec<String> {
    expand(args, dir, syntax, None).expect("permissive response expansion")
}

/// Expand all response files relative to the command directory, rejecting cycles.
pub fn expand_response_files_strict(
    args: Vec<String>,
    dir: &Path,
    syntax: Syntax,
) -> io::Result<Vec<String>> {
    expand_response_files_strict_checked(args, dir, syntax, &mut |_| Ok(()))
}

/// [`expand_response_files_strict`] that reads a response file, nested ones too, only after `check`
/// accepted its canonical path.
pub fn expand_response_files_strict_checked(
    args: Vec<String>,
    dir: &Path,
    syntax: Syntax,
    check: &mut impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<Vec<String>> {
    expand(args, dir, syntax, Some(check))
}

/// Accepts or refuses the canonical path of a response file.
type Check<'a> = &'a mut dyn FnMut(&Path) -> io::Result<()>;

fn expand(
    args: Vec<String>,
    dir: &Path,
    syntax: Syntax,
    mut check: Option<Check<'_>>,
) -> io::Result<Vec<String>> {
    let strict = check.is_some();
    let mut out = Vec::with_capacity(args.len());
    let mut stack = vec![args.into_iter()];
    let mut active = Vec::new();
    while let Some(words) = stack.last_mut() {
        let Some(arg) = words.next() else {
            stack.pop();
            active.pop();
            continue;
        };
        let Some(name) = arg
            .strip_prefix('@')
            .filter(|n| !n.is_empty() && (strict || !out.is_empty()))
        else {
            out.push(arg);
            continue;
        };
        let mut path = dir.join(name);
        if let Some(check) = &mut check {
            let real = path
                .canonicalize()
                .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
            check(&real)?;
            if active.contains(&real) {
                return Err(io::Error::other(format!(
                    "response file cycle: {}",
                    path.display()
                )));
            }
            // Read what was checked, not what the name leads to by then.
            path.clone_from(&real);
            active.push(real);
        } else if stack.len() > 8 {
            continue;
        }
        let Some(text) = read_response(&path) else {
            if strict {
                return Err(io::Error::other(format!(
                    "cannot read response file {}",
                    path.display()
                )));
            }
            continue;
        };
        stack.push(
            match syntax {
                Syntax::Gnu => split_command(&text),
                Syntax::Windows => split_windows(&text),
            }
            .into_iter(),
        );
    }
    Ok(out)
}

/// Whether the command takes MSVC options: the compiler is `cl` or `clang-cl`, or an argument
/// says `--driver-mode=cl`.
pub fn is_msvc(args: &[String]) -> bool {
    args.first().is_some_and(|c| is_cl(c)) || args.iter().any(|a| a == "--driver-mode=cl")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_nested_response_files() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("atlas-rsp-{}", std::process::id()));
        std::fs::create_dir(&root)?;
        let run =
            || expand_response_files_strict(vec!["cl".into(), "@a".into()], &root, Syntax::Windows);
        std::fs::write(root.join("a"), "@b @b")?;
        assert!(run().is_err());
        std::fs::write(root.join("b"), "/I\"a b\"")?;
        assert_eq!(run()?, ["cl", "/Ia b", "/Ia b"]);
        std::fs::write(root.join("b"), "@./a")?;
        assert!(run().unwrap_err().to_string().contains("cycle"));
        std::fs::write(root.join("b"), [0xff])?;
        assert!(run().is_err());
        assert_eq!(
            expand_response_files(vec!["cl".into(), "@a".into()], &root, Syntax::Windows),
            ["cl"]
        );
        std::fs::remove_dir_all(root)
    }

    #[test]
    fn checked_response_files_are_refused_before_they_are_read() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("atlas-rsp-check-{}", std::process::id()));
        std::fs::create_dir_all(root.join("in"))?;
        std::fs::write(root.join("in/a"), "-DA @../in/b")?;
        std::fs::write(root.join("in/b"), "@../secret")?;
        // Not UTF-8: reading it would give another error.
        std::fs::write(root.join("secret"), [0xff])?;
        let allowed = root.join("in").canonicalize()?;
        let mut seen = Vec::new();
        let mut check = |p: &Path| {
            seen.push(p.file_name().unwrap().to_owned());
            if p.starts_with(&allowed) {
                Ok(())
            } else {
                Err(io::Error::other("refused"))
            }
        };
        let args = vec!["cc".into(), "@a".into()];
        let dir = root.join("in");
        let err = expand_response_files_strict_checked(args, &dir, Syntax::Gnu, &mut check);
        assert_eq!(err.unwrap_err().to_string(), "refused");
        assert_eq!(seen, ["a", "b", "secret"]);
        std::fs::remove_dir_all(root)
    }
}
