use std::path::Path;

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

pub(super) fn compiler_syntax(compiler: &str) -> Syntax {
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
    crate::paths::is_windows(w)
        || w.contains('\\')
        || w.to_ascii_lowercase().ends_with(".exe")
        || is_cl(w)
}

/// The compiler's name without folder and `.exe`, lower case.
fn compiler_name(w: &str) -> String {
    let name = w
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(w)
        .to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// Keep the compiler at argv[0], following the wrapper rules in cdb::program_words.
pub(crate) fn strip_wrappers(mut words: Vec<String>) -> Vec<String> {
    let mut at = 0;
    while let Some(word) = words.get(at) {
        let assignment = word.split_once('=').is_some_and(|(key, _)| {
            !key.is_empty()
                && !key.starts_with(|c: char| c.is_ascii_digit())
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        match compiler_name(word).as_str() {
            "libtool" => {
                at += 1;
                while words.get(at).is_some_and(|o| o.starts_with("--")) {
                    at += 1;
                }
            }
            "exec" | "time" | "env" | "ccache" | "sccache" | "distcc" => at += 1,
            _ if assignment => at += 1,
            _ => break,
        }
    }
    words.drain(..at);
    words
}

/// `cl` or `clang-cl` (`clang-cl-18`): a compiler that takes MSVC options.
pub(super) fn is_cl(w: &str) -> bool {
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
    fn go(args: Vec<String>, dir: &Path, syntax: Syntax, depth: usize, out: &mut Vec<String>) {
        for (i, a) in args.into_iter().enumerate() {
            let Some(name) = a.strip_prefix('@').filter(|n| i > 0 && !n.is_empty()) else {
                out.push(a);
                continue;
            };
            let p = Path::new(name);
            let p = if p.is_absolute() {
                p.to_path_buf()
            } else {
                dir.join(p)
            };
            let Some(text) = read_response(&p).filter(|_| depth < 8) else {
                continue;
            };
            let words = match syntax {
                Syntax::Gnu => split_command(&text),
                Syntax::Windows => split_windows(&text),
            };
            // a nested `@` in the file is expanded too; its words are never the compiler
            let mut nested = vec![String::new()];
            nested.extend(words);
            let mut inner = Vec::new();
            go(nested, dir, syntax, depth + 1, &mut inner);
            out.extend(inner.into_iter().skip(1));
        }
    }
    let mut out = Vec::with_capacity(args.len());
    go(args, dir, syntax, 0, &mut out);
    out
}

/// Whether the command takes MSVC options: the compiler is `cl` or `clang-cl`, or an argument
/// says `--driver-mode=cl`.
pub fn is_msvc(args: &[String]) -> bool {
    args.first().is_some_and(|c| is_cl(c)) || args.iter().any(|a| a == "--driver-mode=cl")
}
