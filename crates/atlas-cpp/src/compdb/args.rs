use atlas_common::cdb_path::compiler_name;
pub(super) use atlas_common::cdb_path::compiler_syntax;
#[cfg(test)]
pub(super) use atlas_common::cdb_path::is_cl;
pub use atlas_common::cdb_path::{
    Syntax, command_syntax, expand_response_files, is_msvc, split_command, split_windows,
};
use std::borrow::Cow;

/// Keep the compiler at argv[0] ([`program_start`]).
pub(crate) fn strip_wrappers(mut words: Vec<String>) -> Vec<String> {
    words.drain(..program_start(&words));
    words
}

/// Where the program starts in a command's words, past what runs it: `FOO=bar`, `env -u NAME`,
/// `timeout -s KILL 60`, `ccache`, `libtool --mode=compile` ….
pub(crate) fn program_start(words: &[String]) -> usize {
    let mut at = 0;
    while let Some(word) = words.get(at) {
        let name = compiler_name(word);
        at += 1;
        if name == "libtool" {
            while words.get(at).is_some_and(|o| o.starts_with("--")) {
                at += 1;
            }
        } else if let Some(values) = wrapper_values(&name) {
            while let Some(o) = words.get(at).filter(|o| o.starts_with('-')) {
                at += 1 + usize::from(values.contains(&o.as_str()));
                if o == "--" {
                    break;
                }
            }
            // its duration
            at += usize::from(name == "timeout");
        } else if !word.is_empty() && !assignment(word) {
            return at - 1;
        }
    }
    at
}

/// The options of a command that runs another which take the next word (`env -u NAME`).
fn wrapper_values(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "env" => &["-u", "--unset", "-C", "--chdir"],
        "time" => &["-f", "--format", "-o", "--output"],
        "timeout" => &["-s", "--signal", "-k", "--kill-after"],
        "exec" => &["-a"],
        "ccache" | "sccache" | "distcc" => &[],
        _ => return None,
    })
}

/// `NAME=value`, a shell variable set for the command.
fn assignment(w: &str) -> bool {
    w.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// What a compile option is to the files the command writes, which each unit names its own:
/// `-o a.o`, `-MD`, `-MF a.d`, `-MTa.o`, `-Wp,-MD,a.d`.
pub(crate) enum Output<'a> {
    /// not about them, or a `-Wp,` list without them (`-Wp,-MD,a.d,-DX` → `-Wp,-DX`)
    No(Cow<'a, str>),
    Alone,
    WithNext,
}

/// `-object-file-name=a.o`: the name debug info gives the object, not an `-o`.
pub(super) fn names_object(arg: &str) -> bool {
    arg.starts_with("-object-file-name=")
}

pub(crate) fn output_option(arg: &str) -> Output<'_> {
    const NEXT: [&str; 4] = ["-o", "-MF", "-MT", "-MQ"];
    if NEXT.contains(&arg) {
        return Output::WithNext;
    }
    if matches!(arg, "-MD" | "-MMD" | "-MP")
        || (NEXT.iter().any(|f| arg.starts_with(f)) && !names_object(arg))
    {
        return Output::Alone;
    }
    let Some(list) = arg.strip_prefix("-Wp,") else {
        return Output::No(Cow::Borrowed(arg));
    };
    let (mut kept, mut words) = (Vec::new(), list.split(','));
    while let Some(w) = words.next() {
        match w {
            "-MD" | "-MMD" | "-MF" | "-MT" | "-MQ" => drop(words.next()),
            "-MP" => {}
            _ => kept.push(w),
        }
    }
    match kept.join(",") {
        k if k.is_empty() => Output::Alone,
        k if k == list => Output::No(Cow::Borrowed(arg)),
        k => Output::No(Cow::Owned(format!("-Wp,{k}"))),
    }
}
