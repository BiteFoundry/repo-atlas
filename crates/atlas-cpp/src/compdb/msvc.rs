use crate::parse::{is_c_source, is_cpp_driver};
use std::path::Path;

#[derive(Default)]
struct Language {
    cxx_std: Option<String>,
    c_std: Option<String>,
    c_lang: Option<bool>,
}

/// An MSVC command (`cl.exe`, `clang-cl`) as the clang options libclang takes, which are the
/// ones the rest of the extractor reads (`-I`, `-D`, `-x`, `-std=`). `file` is the entry's source
/// file, for the language of `/std:`. MSVC options take `/` or `-`.
///
/// - `/I`, `/D` (`#` for `=`), `/U`, `/FI` (`-include`), `/external:I` and `-imsvc` (`-isystem`),
///   `/TC`, `/TP`, `/Tc`, `/Tp` (`-x`), `/std:` (only the one for the file's language), `/EHs`,
///   `/EHa`, `/GX` (exceptions), `/MD`, `/MT` and their `d` forms (the macros clang-cl defines:
///   `_MT`, `_DLL`, `_DEBUG`), `/J` (`-funsigned-char`), `/clang:x` (`x`), `-Xclang x`
/// - the clang options clang-cl also takes (`-f…` and `-m…` without `:`, `--…`, `-std=`,
///   `-isystem`, `-include`, `-iquote`, `-idirafter`, `-target`) stay
/// - the rest (output files, optimisation, warnings, debug information, `/Zc:`, `/permissive-`,
///   `/utf-8`, `/nologo`, `/c`, …) is left out: none of it changes what the code declares, and an
///   option libclang does not know would stop the unit. `/link` ends the compile options
pub fn msvc_to_clang(args: &[String], file: &Path) -> Vec<String> {
    let mut out = vec![args.first().cloned().unwrap_or_default()];
    let mut language = Language::default();
    let mut exceptions = false;
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        let Some((o, dash)) = split_option(a) else {
            out.push(a.clone());
            continue;
        };
        if o == "link" {
            break;
        }
        if o.starts_with("-driver-mode=") {
            continue;
        }
        if let Some(r) = o.strip_prefix("clang:") {
            out.push(r.to_string());
        } else if o == "Xclang" {
            out.push("-Xclang".into());
            out.extend(it.next().cloned());
        } else if path_or_define(o, dash, &mut it, &mut out)
            || language.option(o, &mut it, &mut out)
        {
            continue;
        } else if enables_exceptions(o) {
            exceptions = true;
        } else {
            runtime_or_driver(a, o, dash, &mut it, &mut out);
        }
    }
    if exceptions {
        out.extend(["-fexceptions".to_string(), "-fcxx-exceptions".into()]);
    }

    // Preserve CL's default when dropping --driver-mode=cl would expose a C++ driver.
    if language.c_lang.is_none() && is_c_source(file) && is_cpp_driver(args) {
        out.extend(["-x".into(), "c".into()]);
    }
    if let Some(s) = language.standard(file) {
        out.push(format!("-std={s}"));
    }
    out
}

fn split_option(arg: &str) -> Option<(&str, bool)> {
    // On Linux and macOS a slash-prefixed source path can look like an option.
    if let Some(o) = arg.strip_prefix('/') {
        return (!Path::new(arg).is_file()).then_some((o, false));
    }
    arg.strip_prefix('-').map(|o| (o, true))
}

// the value of an option written `/Xvalue` or `/X value`
fn value<'a>(rest: &str, it: &mut impl Iterator<Item = &'a String>) -> Option<String> {
    if rest.is_empty() {
        it.next().cloned()
    } else {
        Some(rest.to_string())
    }
}

fn path_or_define<'a>(
    o: &str,
    dash: bool,
    it: &mut impl Iterator<Item = &'a String>,
    out: &mut Vec<String>,
) -> bool {
    if let Some(r) = o
        .strip_prefix("external:I")
        .or_else(|| o.strip_prefix("imsvc"))
        .or_else(|| o.strip_prefix("isystem").filter(|_| dash))
    {
        if let Some(v) = value(r, it) {
            out.extend(["-isystem".to_string(), v]);
        }
    } else if let Some(r) = o.strip_prefix("FI") {
        if let Some(v) = value(r, it) {
            out.extend(["-include".to_string(), v]);
        }
    } else if let Some(r) = o.strip_prefix('I') {
        if let Some(v) = value(r, it) {
            out.push(format!("-I{v}"));
        }
    } else if let Some(r) = o.strip_prefix('D') {
        if let Some(v) = value(r, it) {
            let v = if v.contains('=') {
                v
            } else {
                v.replacen('#', "=", 1)
            };
            out.push(format!("-D{v}"));
        }
    } else if let Some(r) = o.strip_prefix('U') {
        if let Some(v) = value(r, it) {
            out.push(format!("-U{v}"));
        }
    } else {
        return false;
    }
    true
}

impl Language {
    fn standard(self, file: &Path) -> Option<String> {
        let c = self.c_lang.unwrap_or_else(|| is_c_source(file));
        if c { self.c_std } else { self.cxx_std }
    }

    fn option<'a>(
        &mut self,
        o: &str,
        it: &mut impl Iterator<Item = &'a String>,
        out: &mut Vec<String>,
    ) -> bool {
        if let Some(s) = o.strip_prefix("std:") {
            let s = match s {
                "c++latest" => "c++2c",
                "c++23preview" => "c++23",
                "clatest" => "c2x",
                s => s,
            };
            if s.starts_with("c++") {
                self.cxx_std = Some(s.into());
            } else {
                self.c_std = Some(s.into());
            }
        } else if o == "TC" || o == "TP" {
            self.c_lang = Some(o == "TC");
            out.extend(["-x".to_string(), if o == "TC" { "c" } else { "c++" }.into()]);
        } else if let Some(r) = o.strip_prefix("Tc").or_else(|| o.strip_prefix("Tp")) {
            let c = o.starts_with("Tc");
            self.c_lang = Some(c);
            out.extend(["-x".to_string(), if c { "c" } else { "c++" }.into()]);
            out.extend(value(r, it));
        } else {
            return false;
        }
        true
    }
}

fn enables_exceptions(o: &str) -> bool {
    (o.starts_with("EH") && !o.ends_with('-') && (o.contains('s') || o.contains('a'))) || o == "GX"
}

fn runtime_or_driver<'a>(
    a: &str,
    o: &str,
    dash: bool,
    it: &mut impl Iterator<Item = &'a String>,
    out: &mut Vec<String>,
) {
    if matches!(o, "MD" | "MDd" | "MT" | "MTd") {
        out.push("-D_MT".into());
        if o.starts_with("MD") {
            out.push("-D_DLL".into());
        }
        if o.ends_with('d') {
            out.push("-D_DEBUG".into());
        }
    } else if o == "J" {
        out.push("-funsigned-char".into());
    } else if matches!(
        o,
        "Fo:" | "Fe:" | "Fd:" | "Fp:" | "Fa:" | "Fi:" | "Fm:" | "Fr:" | "FR:"
    ) {
        it.next();
    } else if dash
        && (((o.starts_with('f') || o.starts_with('m')) && !o.contains(':'))
            || o.starts_with('-')
            || o.starts_with("std="))
    {
        out.push(a.to_string());
    } else if dash && matches!(o, "include" | "iquote" | "idirafter" | "target") {
        out.push(a.to_string());
        out.extend(it.next().cloned());
    }
}
