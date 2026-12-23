use super::{CallLine, Lang};
use atlas_model::fx::{FxHashMap, FxHashSet};
use std::borrow::Borrow;
use std::hash::{Hash, Hasher};

type DebugKey = (u32, String);

/// A [`DebugKey`] by a borrowed name: `(u32, &str)` finds one without allocating (a tuple hashes
/// its fields in order and a `String` as its `str`).
pub(super) trait DebugKeyRef {
    fn key(&self) -> (u32, &str);
}

impl DebugKeyRef for DebugKey {
    fn key(&self) -> (u32, &str) {
        (self.0, &self.1)
    }
}

impl DebugKeyRef for (u32, &str) {
    fn key(&self) -> (u32, &str) {
        *self
    }
}

impl Hash for dyn DebugKeyRef + '_ {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.key().hash(h);
    }
}

impl PartialEq for dyn DebugKeyRef + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for dyn DebugKeyRef + '_ {}

impl<'a> Borrow<dyn DebugKeyRef + 'a> for DebugKey {
    fn borrow(&self) -> &(dyn DebugKeyRef + 'a) {
        self
    }
}

/// Exact Atlas source keys. Keep all IDs at a shared key so projection can detect ambiguity.
pub struct DebugIndex {
    pub(super) lang: Lang,
    pub(super) files: FxHashMap<String, FxHashMap<DebugKey, Vec<usize>>>,
    pub(super) ranges: FxHashMap<String, Vec<(u32, u32, usize)>>,
    pub(super) ids: Vec<String>,
    pub(super) trait_lines: FxHashSet<CallLine>,
}

impl DebugIndex {
    pub fn new<'a>(
        functions: impl IntoIterator<Item = (&'a str, u32, &'a str, &'a str, u32)>,
    ) -> Self {
        let mut index = Self {
            lang: Lang::Rust,
            files: FxHashMap::default(),
            ranges: FxHashMap::default(),
            ids: Vec::new(),
            trait_lines: FxHashSet::default(),
        };
        for (file, line, id, code, fn_line_offset) in functions {
            let name = id.rsplit("::").next().unwrap_or(id);
            let name = name.trim_start_matches("r#");
            let path = file.replace('\\', "/");
            let i = index.ids.len();
            let end = line + code.lines().count().saturating_sub(1) as u32;
            index
                .ranges
                .entry(path.clone())
                .or_default()
                .push((line, end, i));
            let file = index.files.entry(path).or_default();
            index.ids.push(id.into());
            file.entry((line, name.into())).or_default().push(i);
            if fn_line_offset > 0 {
                file.entry((line + fn_line_offset, name.into()))
                    .or_default()
                    .push(i);
            }
        }
        index
    }

    pub fn new_cpp<'a>(
        functions: impl IntoIterator<Item = (&'a str, u32, &'a str, &'a str, &'a str)>,
    ) -> Self {
        let mut index = Self {
            lang: Lang::Cpp,
            files: FxHashMap::default(),
            ranges: FxHashMap::default(),
            ids: Vec::new(),
            trait_lines: FxHashSet::default(),
        };
        let mut ids = FxHashMap::default();
        let mut headers = FxHashMap::<String, FxHashMap<DebugKey, Vec<usize>>>::default();
        for (file, line, id, name, code) in functions {
            let i = *ids.entry(id).or_insert_with(|| {
                index.ids.push(id.into());
                index.ids.len() - 1
            });
            let name = cpp_short_name(name);
            let file = file.replace('\\', "/");
            let end = line + code.lines().count().saturating_sub(1) as u32;
            index
                .ranges
                .entry(file.clone())
                .or_default()
                .push((line, end, i));
            let keys = index.files.entry(file.clone()).or_default();
            insert_key(keys, (line, name.into()), i);
            let header = code.split_once('{').map_or(code, |(header, _)| header);
            if let Some((signature, _)) = header.split_once('(')
                && let Some(spelling) = signature
                    .trim_end()
                    .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                && !spelling.is_empty()
                && name
                    .strip_suffix(spelling)
                    .is_some_and(|prefix| prefix.ends_with('_'))
            {
                // A TU can compile a C header with an optional macro namespace prefix.
                insert_key(
                    headers.entry(file.clone()).or_default(),
                    (line, spelling.into()),
                    i,
                );
            }
            // Atlas records the extent start. Clang can point at the name or opening brace.
            if let Some((_, later)) = header.split_once('\n') {
                let keys = headers.entry(file).or_default();
                for offset in 1..=later.split('\n').count() as u32 {
                    insert_key(keys, (line + offset, name.into()), i);
                }
            }
        }
        for (file, aliases) in headers {
            let exact = index.files.entry(file).or_default();
            for (key, ids) in aliases {
                exact.entry(key).or_insert(ids);
            }
        }
        index
    }

    /// Attribute macros can give a handwritten trait method the debug location of its impl header.
    pub fn register_impl_header(
        &mut self,
        file: &str,
        line_1based: u32,
        method_name: &str,
        idx: usize,
    ) {
        if let Some(keys) = self.files.get_mut(file) {
            insert_key(keys, (line_1based, method_name.into()), idx);
        }
    }

    /// Track source calls by the ordinal of their function in this debug index.
    pub fn track_trait_lines(&mut self, lines: impl IntoIterator<Item = CallLine>) {
        self.trait_lines.extend(lines);
    }

    /// Register AST body start lines (`CompoundStmt` / `TryStmt`) for C++ functions so header
    /// aliases cover leading `requires` clauses or brace initializers without string scanning.
    pub fn register_cpp_body_lines<'a>(
        &mut self,
        entries: impl IntoIterator<Item = (&'a str, u32, u32, &'a str, usize)>,
    ) {
        let mut headers = FxHashMap::<String, FxHashMap<DebugKey, Vec<usize>>>::default();
        for (file, start_line, body_line, name, id) in entries {
            if body_line <= start_line {
                continue;
            }
            let name = cpp_short_name(name);
            let keys = headers.entry(file.replace('\\', "/")).or_default();
            for line in (start_line + 1)..=body_line {
                insert_key(keys, (line, name.into()), id);
            }
        }
        for (file, aliases) in headers {
            let exact = self.files.entry(file).or_default();
            for (key, ids) in aliases {
                exact.entry(key).or_insert(ids);
            }
        }
    }
}

fn insert_key(keys: &mut FxHashMap<DebugKey, Vec<usize>>, key: DebugKey, id: usize) {
    let ids = keys.entry(key).or_default();
    if !ids.contains(&id) {
        ids.push(id);
    }
}

pub(super) fn cpp_short_name(name: &str) -> &str {
    let short = name.split(['(', '<']).next().unwrap();
    let scope = if short.starts_with("operator") {
        0
    } else {
        short
            .find("::operator")
            .or_else(|| short.rfind("::"))
            .map_or(0, |i| i + 2)
    };
    let name = &name[scope..];
    if let Some(op) = name.strip_prefix("operator") {
        let token = ["()", "<=>", "<<=", "<<", "<=", "<"]
            .into_iter()
            .find(|token| op.starts_with(token));
        if let Some(token) = token {
            return &name[.."operator".len() + token.len()];
        }
    }
    name.split(['(', '<']).next().unwrap().trim_end()
}
