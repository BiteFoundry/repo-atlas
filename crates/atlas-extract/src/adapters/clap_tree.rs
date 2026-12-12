use std::collections::{HashMap, HashSet};

/// The ways down to one clap enum: (the top's name when one binary holds several command lines, the
/// subcommand names on the way)
type ClapPaths = Vec<(Option<String>, Vec<String>)>;

/// Top-level `#[derive(Parser)]` entries holding an enum: `(top name when one pkg has several
/// named Parsers, Parser about)`.
pub(super) type TopParsers = Vec<(Option<String>, Option<String>)>;

/// The clap derive subcommand tree: which enums hang under which variant, and every path from the
/// top of a command line (a `#[derive(Parser)]` type) down to each enum.
pub(super) struct ClapTree {
    pub(super) enum_of: HashMap<*const crate::syntax::Variant, (String, String)>,
    /// enum → every path down to it. A flattened variant adds no name
    paths: HashMap<(String, String), ClapPaths>,
    /// top-level subcommand enum → the `#[derive(Parser)]` types directly holding it
    pub(super) top_parsers: HashMap<(String, String), TopParsers>,
    /// variants that hold subcommands of their own
    pub(super) groups: HashSet<*const crate::syntax::Variant>,
}

impl ClapTree {
    pub(super) fn tops(&self, v: &crate::syntax::Variant) -> Option<&ClapPaths> {
        self.paths.get(self.enum_of.get(&std::ptr::from_ref(v))?)
    }
}

/// Paths from a top down to an enum are capped per enum (an enum reused under many parents).
const CLAP_PATHS_MAX: usize = 64;

type Key = (String, String);

// a type name written in `pkg`: that package's, or the only one of that name elsewhere
fn resolve<V>(map: &HashMap<Key, V>, pkg: &str, name: &str) -> Option<Key> {
    let own = (pkg.to_string(), name.to_string());
    if map.contains_key(&own) {
        return Some(own);
    }
    let mut other = map.keys().filter(|(_, n)| n == name);
    match (other.next(), other.next()) {
        (Some(k), None) => Some(k.clone()),
        _ => None,
    }
}

// the subcommand enums a type brings: itself, or what an `Args` struct holds
fn enums(
    variants: &HashMap<Key, Vec<&crate::syntax::Variant>>,
    types: &HashMap<Key, &crate::syntax::ClapType>,
    pkg: &str,
    name: &str,
    depth: usize,
) -> Vec<Key> {
    if let Some(k) = resolve(variants, pkg, name) {
        return vec![k];
    }
    let Some(k) = resolve(types, pkg, name).filter(|_| depth < 4) else {
        return Vec::new();
    };
    let t = types[&k];
    t.subs
        .iter()
        .chain(&t.flats)
        .flat_map(|s| enums(variants, types, &k.0, s, depth + 1))
        .collect()
}

fn walk(
    children: &HashMap<Key, Vec<(Option<String>, Key)>>,
    paths: &mut HashMap<Key, ClapPaths>,
    key: &Key,
    top: &Option<String>,
    words: &mut Vec<String>,
    stack: &mut Vec<Key>,
) {
    let here = paths.entry(key.clone()).or_default();
    if here.len() >= CLAP_PATHS_MAX {
        return;
    }
    here.push((top.clone(), words.clone()));
    stack.push(key.clone());
    for (name, child) in children.get(key).into_iter().flatten() {
        if stack.contains(child) {
            continue;
        }
        words.extend(name.iter().cloned());
        walk(children, paths, child, top, words, stack);
        words.truncate(words.len() - usize::from(name.is_some()));
    }
    stack.pop();
}

pub(super) fn clap_tree(
    variants: &HashMap<(String, String), Vec<&crate::syntax::Variant>>,
    types: &HashMap<(String, String), &crate::syntax::ClapType>,
) -> ClapTree {
    let mut enum_of = HashMap::new();
    let mut groups = HashSet::new();
    let mut children: HashMap<Key, Vec<(Option<String>, Key)>> = HashMap::new();
    for (key, list) in variants {
        for v in list {
            enum_of.insert(std::ptr::from_ref(*v), key.clone());
            for t in &v.holds {
                for e in enums(variants, types, &key.0, t, 0) {
                    if !v.flatten {
                        groups.insert(std::ptr::from_ref(*v));
                    }
                    children
                        .entry(key.clone())
                        .or_default()
                        .push(((!v.flatten).then(|| v.name.clone()), e));
                }
            }
        }
    }
    // the tops: `Parser` enums and what `Parser` structs hold. When one package has several
    // with their own names (`atlassian` and `confluence`, picked by argv[0]), each path starts with
    // that name; otherwise with the binary the matching code is in
    let mut tops: Vec<(&Key, &crate::syntax::ClapType)> = types
        .iter()
        .filter(|(_, t)| t.parser)
        .map(|(k, t)| (k, *t))
        .collect();
    tops.sort_by(|a, b| a.0.cmp(b.0));
    let mut names: HashMap<&str, HashSet<&str>> = HashMap::new();
    for (k, t) in &tops {
        if let Some(n) = &t.cmd_name {
            names.entry(k.0.as_str()).or_default().insert(n.as_str());
        }
    }
    let mut paths: HashMap<Key, ClapPaths> = HashMap::new();
    let mut top_parsers: HashMap<Key, TopParsers> = HashMap::new();
    for (k, t) in tops {
        let top = t
            .cmd_name
            .clone()
            .filter(|_| names.get(k.0.as_str()).is_some_and(|n| n.len() > 1));
        let starts = if t.is_enum {
            variants
                .contains_key(k)
                .then(|| k.clone())
                .into_iter()
                .collect()
        } else {
            t.subs
                .iter()
                .chain(&t.flats)
                .flat_map(|s| enums(variants, types, &k.0, s, 0))
                .collect::<Vec<_>>()
        };
        for s in starts {
            let entry = (top.clone(), t.about.clone());
            let list = top_parsers.entry(s.clone()).or_default();
            if !list.contains(&entry) {
                list.push(entry);
            }
            walk(
                &children,
                &mut paths,
                &s,
                &top,
                &mut Vec::new(),
                &mut Vec::new(),
            );
        }
    }
    ClapTree {
        enum_of,
        paths,
        top_parsers,
        groups,
    }
}
