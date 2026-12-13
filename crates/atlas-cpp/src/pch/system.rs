use super::{BTreeSet, HashMap, Path, PathBuf, Scope};
use std::collections::hash_map::Entry;

fn directive_lines(source: &str) -> Option<Vec<&str>> {
    let mut lines = Vec::new();
    let mut rest = source;
    while !rest.trim_start().is_empty() {
        rest = rest.trim_start();
        if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment.split_once("*/")?.1;
            continue;
        }
        let (line, next) = rest.split_once('\n').unwrap_or((rest, ""));
        rest = next;
        if let Some(directive) = line.strip_prefix('#') {
            lines.push(directive.split("//").next()?.trim());
        }
    }

    Some(lines)
}

// Cache direct directives, not their closure: a header cycle can be entered from either end.
pub(super) fn directives(path: &Path, unit: bool, scope: &Scope) -> Option<Vec<String>> {
    let source = scope.read_to_string(path).ok()?;

    let mut lines = directive_lines(&source)?;
    // The conventional outer #ifndef / #define pair only prevents repeat inclusion.
    if let (false, [first, second, .., "endif"]) = (unit, lines.as_slice())
        && let Some(guard) = first.strip_prefix("ifndef ")
        && second.strip_prefix("define ") == Some(guard)
    {
        lines = lines[2..lines.len() - 1].to_vec();
    }
    let mut includes = Vec::new();
    let mut depth = 0usize;
    let mut before_include = true;
    for directive in lines {
        let name = directive.split(|c: char| !c.is_ascii_alphabetic()).next()?;
        let arg = directive[name.len()..].trim_start();
        match name {
            "define" | "undef" if unit && before_include => return None,
            "if" | "ifdef" | "ifndef" => depth += 1,
            "endif" => depth = depth.saturating_sub(1),
            "include" => {
                before_include = false;
                if depth == 0
                    && let Some(header) = literal(arg)
                {
                    includes.push(header.to_owned());
                }
            }
            _ => {}
        }
    }
    Some(includes)
}

fn literal(arg: &str) -> Option<&str> {
    let end = match arg.as_bytes().first()? {
        b'<' => '>',
        b'"' => '"',
        _ => return None,
    };
    Some(&arg[..=arg[1..].find(end)?])
}

/// A file's direct `<system>` names and the `"local"` headers found for it with a group's folders.
type Edges = (Vec<String>, Vec<PathBuf>);

fn edges(path: &Path, includes: Vec<String>, dirs: &[PathBuf], scope: &Scope) -> Option<Edges> {
    let (mut system, mut local) = (Vec::new(), Vec::new());
    for inc in includes {
        let name = &inc[1..];
        if inc.starts_with('<') {
            if !matches!(name, "cassert" | "assert.h") {
                system.push(name.to_owned());
            }
        } else if let Some(header) = std::iter::once(path.parent()?)
            .chain(dirs.iter().map(PathBuf::as_path))
            .map(|d| d.join(name))
            .find(|p| scope.exists(p))
        {
            local.push(scope.normalize(&header));
        }
    }
    Some((system, local))
}

pub(super) fn candidates(
    file: &Path,
    dirs: &[PathBuf],
    seen: &mut HashMap<PathBuf, Edges>,
    scope: &Scope,
) -> Option<BTreeSet<String>> {
    let (system, mut queue) = edges(file, directives(file, true, scope)?, dirs, scope)?;
    let mut headers = BTreeSet::from_iter(system);
    let mut visited = BTreeSet::from([file.to_owned()]);
    while let Some(header) = queue.pop() {
        if !visited.insert(header.clone()) {
            continue;
        }
        let (system, local) = match seen.entry(header) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => {
                let includes = directives(e.key(), false, scope).unwrap_or_default();
                let direct = edges(e.key(), includes, dirs, scope)?;
                e.insert(direct)
            }
        };
        headers.extend(system.iter().cloned());
        queue.extend(local.iter().cloned());
    }
    Some(headers)
}
