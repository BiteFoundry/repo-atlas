use crate::defs::{Def, Role, is_const_or_static_sig};
use crate::ids::BySymbol;
use crate::index::{Index, Kind, Pos, Range};
use crate::modules::BuildUnit;
use crate::symbol::Symbol;
use crate::traits::trait_name;
use crate::workspace::Workspace;
use crate::{cfg, syntax, workspace};
use atlas_model::fx::FxHashMap;
use atlas_model::schema::{CallSite, EdgeKind};
use std::collections::{BTreeMap, HashSet};

/// The directory part two paths share, in segments.
pub(super) fn shared_dirs(a: &str, b: &str) -> usize {
    a.split('/')
        .zip(b.split('/'))
        .take_while(|(x, y)| x == y)
        .count()
}

/// Condition label attached to a call site before edge folding.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Guard {
    /// Display text before the final edge label is clipped.
    pub label: String,
    /// Full identity when the display omits a long match scrutinee.
    pub full: Option<String>,
}

pub(super) type SiteCond = Vec<Guard>;

impl Guard {
    pub(crate) fn from_cond(c: &syntax::Cond) -> Self {
        Self {
            label: c.label.clone(),
            full: c.full.clone(),
        }
    }
}

/// One place a function reaches another.
#[derive(Debug, Clone)]
pub(crate) struct Site {
    pub to: usize,
    pub kind: EdgeKind,
    pub cond: Option<SiteCond>,
    pub via: Option<String>,
    pub inferred: bool,
    /// where the call is written, when the site is a reference in the source
    pub site: Option<CallSite>,
}

/// What the adapters look things up in.
pub(crate) struct Ctx<'a> {
    pub ix: &'a Index,
    pub ws: &'a Workspace,
    pub(super) compiler_workspace: Option<(&'a std::path::Path, &'a workspace::FeatureRequest)>,
    pub(super) defs: &'a [Def],
    pub ids: &'a [String],
    pub(super) by_symbol: &'a BySymbol<'a>,
    pub syntax: Vec<Option<syntax::Syntax>>,
    /// per document: functions sorted by start
    pub(super) per_doc: Vec<Vec<usize>>,
    pub(super) fn_ranges: Vec<syntax::RangeIndex>,
    line_starts: Vec<Vec<usize>>,
    /// per document: reference position → symbol
    refs_at: Vec<FxHashMap<Pos, &'a str>>,
    /// (document, name position) → function
    def_at: FxHashMap<(usize, Pos), usize>,
    pub(super) texts: &'a [Option<String>],
    /// per document: the cargo target its code is compiled in, as (package, target) indexes
    targets: Vec<Option<BuildUnit>>,
    pub(super) module_units: Vec<BTreeMap<BuildUnit, cfg::CfgExpr>>,
    /// per document: `const`/`static` initializer ranges sorted by `(start, Reverse(end))`
    pub(super) const_inits: Vec<Vec<Range>>,
}

/// Where the modules of a target's root file live: `src/lib.rs` → `src/`, `src/bin/uv.rs` →
/// `src/bin/uv/`.
pub(super) fn module_dir(src_path: &str) -> String {
    let (dir, base) = src_path.rsplit_once('/').unwrap_or(("", src_path));
    let stem = base.strip_suffix(".rs").unwrap_or(base);
    let dir = if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    };
    if ["main", "lib", "mod"].contains(&stem) {
        dir
    } else {
        format!("{dir}{stem}/")
    }
}

pub(crate) const LIB_KINDS: [&str; 6] =
    ["lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"];

/// The target of a package whose code `file` is: the one it is the root file of, else the one whose
/// module folder holds it most closely. `None` when two targets share that folder (`src/main.rs`
/// next to `src/lib.rs`).
pub(super) fn target_of(p: &workspace::Package, file: &str) -> Option<usize> {
    if let Some(t) = p.targets.iter().position(|t| t.src_path == file) {
        return Some(t);
    }
    let dirs: Vec<(usize, String)> = p
        .targets
        .iter()
        .enumerate()
        .map(|(i, t)| (i, module_dir(&t.src_path)))
        .filter(|(_, d)| file.starts_with(d.as_str()))
        .collect();
    let longest = dirs.iter().map(|(_, d)| d.len()).max()?;
    let mut best = dirs.iter().filter(|(_, d)| d.len() == longest);
    let (t, _) = best.next()?;
    best.next().is_none().then_some(*t)
}

/// The first segment of the path the name at `col` ends (`uv` for `uv::cli::main`), and the
/// name itself.
pub(super) fn path_at(line: &str, col: usize) -> Option<(&str, &str)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let rest = line.get(col..)?;
    let name = &rest[..rest.find(|c: char| !word(c)).unwrap_or(rest.len())];
    let mut head = name;
    let mut before = line.get(..col)?;
    while let Some(b) = before.trim_end().strip_suffix("::") {
        let b = b.trim_end();
        let start = b
            .char_indices()
            .rev()
            .find(|(_, c)| !word(*c))
            .map_or(0, |(i, c)| i + c.len_utf8());
        if start == b.len() {
            break;
        }
        head = &b[start..];
        before = &b[..start];
    }
    Some((head, name))
}

pub(super) fn through_crate(
    line: &str,
    at: Pos,
    syntax: Option<&syntax::Syntax>,
    crate_name: &str,
) -> bool {
    path_at(line, at.col as usize).is_some_and(|(head, _)| {
        let head = syntax
            .and_then(|s| s.uses.iter().find(|(n, _)| n == head))
            .and_then(|(_, path)| path.first())
            .map_or(head, String::as_str);
        head == crate_name
    })
}

pub(super) fn closest_function(
    ix: &Index,
    doc: usize,
    candidates: impl Iterator<Item = usize>,
    doc_of: impl Fn(usize) -> usize,
) -> Option<usize> {
    candidates.max_by_key(|&i| {
        let target = doc_of(i);
        (
            target == doc,
            shared_dirs(&ix.documents[target].path, &ix.documents[doc].path),
            std::cmp::Reverse(i),
        )
    })
}

impl<'a> Ctx<'a> {
    pub(super) fn new(
        ix: &'a Index,
        ws: &'a Workspace,
        defs: &'a [Def],
        ids: &'a [String],
        by_symbol: &'a BySymbol<'a>,
        syntax: Vec<Option<syntax::Syntax>>,
        texts: &'a [Option<String>],
    ) -> Self {
        let targets = ix
            .documents
            .iter()
            .map(|d| {
                let pkg = ws.package_of(&d.path)?;
                let p = ws.packages.iter().position(|p| std::ptr::eq(p, pkg))?;
                Some((p, target_of(&ws.packages[p], &d.path)?))
            })
            .collect();
        let mut per_doc: Vec<Vec<usize>> = vec![Vec::new(); ix.documents.len()];
        let mut def_at = FxHashMap::default();
        for (i, d) in defs.iter().enumerate() {
            per_doc[d.doc].push(i);
            def_at.insert((d.doc, d.at), i);
        }
        for v in &mut per_doc {
            v.sort_by_key(|&i| (defs[i].range.start, std::cmp::Reverse(defs[i].range.end)));
        }
        let fn_ranges = per_doc
            .iter()
            .map(|v| syntax::RangeIndex::new(v.iter().map(|&i| defs[i].range)))
            .collect();
        let line_starts = texts
            .iter()
            .map(|t| {
                let t = t.as_deref().unwrap_or_default();
                std::iter::once(0)
                    .chain(t.match_indices('\n').map(|(i, _)| i + 1))
                    .take_while(|&i| i < t.len())
                    .collect()
            })
            .collect();
        let refs_at = ix
            .documents
            .iter()
            .map(|d| d.refs.iter().map(|r| (r.at, &*r.symbol)).collect())
            .collect();
        let const_inits = ix
            .documents
            .iter()
            .enumerate()
            .map(|(di, d)| {
                let mut v: Vec<Range> = if let Some(s) = &syntax[di] {
                    s.consts.iter().map(|c| c.init).collect()
                } else {
                    let lines: Option<Vec<&str>> =
                        texts[di].as_deref().map(|t| t.lines().collect());
                    d.defs
                        .iter()
                        .filter(|def| {
                            let kind = ix.kind(&def.symbol);
                            if kind.is_function()
                                || matches!(
                                    kind,
                                    Kind::Field
                                        | Kind::Type
                                        | Kind::Trait
                                        | Kind::Module
                                        | Kind::Variant
                                )
                            {
                                return false;
                            }
                            let sig = ix.symbols.get(&def.symbol).and_then(|i| i.sig.as_deref());
                            let line = lines
                                .as_ref()
                                .and_then(|ls| ls.get(def.at.line as usize).copied());
                            (kind.is_const_or_static()
                                || (def.symbol.ends_with('.')
                                    && !def.symbol.ends_with(").")
                                    && (sig.is_some_and(is_const_or_static_sig)
                                        || line.is_some_and(is_const_or_static_sig))))
                                && def.range.start < def.range.end
                        })
                        .map(|def| def.range)
                        .collect()
                };
                v.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
                v
            })
            .collect();
        Self {
            ix,
            ws,
            defs,
            ids,
            by_symbol,
            syntax,
            per_doc,
            fn_ranges,
            line_starts,
            refs_at,
            def_at,
            texts,
            targets,
            module_units: vec![BTreeMap::new(); ix.documents.len()],
            const_inits,
            compiler_workspace: None,
        }
    }

    /// The innermost function whose item holds `at`.
    pub fn enclosing(&self, doc: usize, at: Pos) -> Option<usize> {
        self.fn_ranges[doc]
            .find(at, |_| true)
            .map(|i| self.per_doc[doc][i])
    }

    /// Whether `at` in `doc` falls inside a `const` or `static` initializer declared inside
    /// `func` (and not enclosing `func`, as when `func` is a nested `fn` inside a `const`/`static`).
    pub fn in_local_const_init(&self, doc: usize, at: Pos, func: usize) -> bool {
        let fn_range = self.defs[func].range;
        let inits = &self.const_inits[doc];
        let end = inits.partition_point(|r| r.start <= at);
        inits[..end].iter().rev().any(|init| {
            init.contains(at) && fn_range.start <= init.start && init.end <= fn_range.end
        })
    }

    /// Whether `at` in `doc` falls inside a nested `const`/`static` initializer strictly inside
    /// `outer_init`.
    pub fn in_nested_const_init(&self, doc: usize, at: Pos, outer_init: Range) -> bool {
        let inits = &self.const_inits[doc];
        let end = inits.partition_point(|r| r.start <= at);
        inits[..end].iter().rev().any(|init| {
            init.contains(at)
                && *init != outer_init
                && outer_init.start <= init.start
                && init.end <= outer_init.end
        })
    }

    /// The function a symbol named at `at` in `doc` is; with several (one per binary), the one
    /// nearest `doc`. rust-analyzer gives the items of a package's targets the same symbol, so
    /// `uv::main` called from `src/bin/uv.rs` has the library's `main` and the binary's own: the
    /// code of a target reaches its own items and the library's, and a path through the library's
    /// name (`uv::main`, or a name a `use uv::…` brings in) or one that would name the calling
    /// function itself goes to the library.
    pub fn resolve(&self, symbol: &str, doc: usize, at: Pos) -> Option<usize> {
        let all = self.by_symbol.get(symbol)?;
        if all.len() == 1 {
            return Some(all[0]);
        }
        let narrowed = self.by_target(all, doc, at);
        let c = narrowed.as_deref().unwrap_or(all);
        if c.len() == 1 {
            return Some(c[0]);
        }
        let production = self
            .enclosing(doc, at)
            .is_none_or(|i| self.defs[i].role == Role::Graph);
        let cfg_variant = c.iter().copied().filter(|&i| {
            let d = &self.defs[i];
            (d.role == Role::Graph) == production
                && !d.cfg.is_unconditional()
                && c.iter()
                    .any(|&j| self.defs[j].doc == d.doc && self.defs[j].role != d.role)
        });
        if let [only] = cfg_variant.collect::<Vec<_>>().as_slice() {
            return Some(*only);
        }
        if let Some(i) = self.resolve_in_scope(c, doc, at) {
            return Some(i);
        }
        closest_function(self.ix, doc, c.iter().copied(), |i| self.defs[i].doc)
    }

    /// Break same-file ties by the scope that declares each candidate. Items declared in a
    /// function are visible throughout that function, including before the declaration.
    fn resolve_in_scope(&self, candidates: &[usize], doc: usize, at: Pos) -> Option<usize> {
        use std::cmp::Reverse;

        let local = candidates
            .iter()
            .copied()
            .filter(|&i| self.defs[i].doc == doc);
        local.clone().nth(1)?;
        let functions = &self.per_doc[doc];
        local
            .filter_map(|i| {
                let item = self.defs[i].range;
                let before = functions.partition_point(|&j| self.defs[j].range.start < item.start);
                let scope = functions[..before]
                    .iter()
                    .rev()
                    .map(|&j| self.defs[j].range)
                    .find(|r| r.contains(item.start) && item.end <= r.end);
                if scope.is_some_and(|r| !r.contains(at)) {
                    return None;
                }
                Some((scope.map(|r| (r.start, Reverse(r.end))), Reverse(i)))
            })
            .max()
            .map(|(_, Reverse(i))| i)
    }

    /// The candidates the code at `at` can reach when they are in different targets of one
    /// package (see [`Ctx::resolve`]); `None` to leave them as they are.
    fn by_target(&self, c: &[usize], doc: usize, at: Pos) -> Option<Vec<usize>> {
        let (pkg, here) = self.target_of_doc(doc)?;
        let of = |i: usize| {
            self.target_of_doc(self.defs[i].doc)
                .filter(|(p, _)| *p == pkg)
        };
        let first = of(c[0])?;
        if c.iter().all(|&i| of(i) == Some(first)) {
            return None;
        }
        let p = &self.ws.packages[pkg];
        let lib = p
            .targets
            .iter()
            .position(|t| t.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str())));
        let own: Vec<usize> = c
            .iter()
            .copied()
            .filter(|&i| of(i).map(|(_, t)| t) == Some(here))
            .collect();
        let Some(lib) = lib.filter(|&l| l != here) else {
            return (!own.is_empty()).then_some(own);
        };
        let in_lib: Vec<usize> = c
            .iter()
            .copied()
            .filter(|&i| of(i).map(|(_, t)| t) == Some(lib))
            .collect();
        if own.is_empty() || in_lib.is_empty() {
            let reach: Vec<usize> = own.into_iter().chain(in_lib).collect();
            return (!reach.is_empty()).then_some(reach);
        }
        let lib_name = p.targets[lib].name.replace('-', "_");
        let line = self.line(doc, at.line).unwrap_or("");
        let through_lib = through_crate(line, at, self.syntax[doc].as_ref(), &lib_name);
        let caller = self.enclosing(doc, at);
        let itself = own.iter().any(|&i| Some(i) == caller);
        Some(if through_lib || itself { in_lib } else { own })
    }

    pub fn is_graph(&self, i: usize) -> bool {
        self.defs[i].role == Role::Graph
    }

    pub fn target_of_doc(&self, doc: usize) -> Option<BuildUnit> {
        let units = &self.module_units[doc];
        match units.len() {
            0 => self.targets[doc],
            1 => units.keys().next().copied(),
            _ => None,
        }
    }

    pub(super) fn active_in_program(
        &self,
        doc: usize,
        cfg: &cfg::CfgExpr,
        prog: &workspace::ProgramFeatures,
        target: Option<&cfg::TargetCfg>,
    ) -> bool {
        let units = &self.module_units[doc];
        prog.units.iter().any(|&unit| {
            if !self.doc_in_target(doc, unit) {
                return false;
            }
            let features = prog.features.get(&self.ws.packages[unit.0].name);
            let context = cfg::CfgContext {
                test: false,
                features,
                target,
            };
            cfg.eval(&context) != cfg::Tri::False
                && units
                    .get(&unit)
                    .is_none_or(|cfg| cfg.eval(&context) != cfg::Tri::False)
        })
    }

    pub(super) fn doc_in_target(&self, doc: usize, (pi, ti): BuildUnit) -> bool {
        let units = &self.module_units[doc];
        if !units.is_empty() {
            return units.contains_key(&(pi, ti));
        }
        if let Some(unit) = self.targets[doc] {
            return unit == (pi, ti);
        }
        let path = &self.ix.documents[doc].path;
        let pkg = &self.ws.packages[pi];
        self.ws
            .package_of(path)
            .is_some_and(|p| std::ptr::eq(p, pkg))
            && path.starts_with(&module_dir(&pkg.targets[ti].src_path))
    }

    pub(super) fn call_at(&self, doc: usize, at: Pos) -> Option<&syntax::Call> {
        let calls = &self.syntax[doc].as_ref()?.calls;
        calls
            .get(calls.partition_point(|c| c.at < at))
            .filter(|c| c.at == at)
    }

    pub fn symbol_at(&self, doc: usize, at: Pos) -> Option<&'a str> {
        self.refs_at[doc].get(&at).copied()
    }

    pub(super) fn impl_lib_trait(&self, i: usize, members: &HashSet<&str>) -> Option<String> {
        let d = &self.defs[i];
        let (_, Some(written)) = d.sym.impl_of()? else {
            return None;
        };
        let im = self.syntax[d.doc]
            .as_ref()?
            .impls
            .iter()
            .filter(|im| im.range.contains(d.at))
            .max_by_key(|im| im.range.start)?;
        let (name, at) = im.trait_.as_ref()?;
        let tr = Symbol::parse(self.symbol_at(d.doc, *at)?)?;
        // the impl the index names the method under, not one around it
        if members.contains(tr.package.as_str()) || trait_name(written) != name {
            return None;
        }
        Some(tr.path())
    }

    pub fn def_at(&self, doc: usize, at: Pos) -> Option<usize> {
        self.def_at
            .get(&(doc, at))
            .copied()
            .filter(|&i| self.is_graph(i))
    }

    /// Graph functions referenced inside `range`, with where, in source order.
    pub fn functions_in(&self, doc: usize, range: Range) -> Vec<(Pos, usize)> {
        let refs = &self.ix.documents[doc].refs;
        let start = refs.partition_point(|r| r.at < range.start);
        refs[start..]
            .iter()
            .take_while(|r| range.contains(r.at))
            .filter_map(|r| {
                self.resolve(&r.symbol, doc, r.at)
                    .filter(|&i| self.is_graph(i))
                    .map(|i| (r.at, i))
            })
            .collect()
    }

    /// The document a function is defined in.
    pub fn doc_of(&self, i: usize) -> usize {
        self.defs[i].doc
    }

    /// `Type::method` or the function's name.
    pub fn display(&self, i: usize) -> String {
        self.defs[i].sym.display()
    }

    pub fn code(&self, i: usize) -> &str {
        &self.defs[i].item.code
    }

    /// A document's source text (`None` for files outside the workspace).
    pub fn text(&self, doc: usize) -> Option<&'a str> {
        self.texts[doc].as_deref()
    }

    pub fn line(&self, doc: usize, line: u32) -> Option<&'a str> {
        let starts = &self.line_starts[doc];
        let i = line as usize;
        let start = *starts.get(i)?;
        let text = self.text(doc)?;
        let end = starts.get(i + 1).copied().unwrap_or(text.len());
        text[start..end].lines().next()
    }

    /// Where `at` is in the text of a document, its end for a place past it.
    pub(crate) fn offset(&self, doc: usize, at: Pos) -> usize {
        let len = self.texts[doc].as_ref().map_or(0, String::len);
        let start = self.line_starts[doc].get(at.line as usize);
        start.map_or(len, |start| (start + at.col as usize).min(len))
    }

    pub fn range(&self, i: usize) -> Range {
        self.defs[i].range
    }

    pub fn fn_at(&self, i: usize) -> Pos {
        self.defs[i].at
    }

    pub fn def_count(&self) -> usize {
        self.defs.len()
    }

    pub fn summary(&self, i: usize) -> Option<String> {
        self.ix
            .symbols
            .get(&self.defs[i].symbol)
            .and_then(|s| s.doc.as_deref())
            .and_then(atlas_common::source::first_sentence)
    }

    /// All branch and match guards enclosing this position within the function, outermost first.
    pub fn cond_at(&self, doc: usize, at: Pos, func: usize) -> Option<SiteCond> {
        let f = self.defs[func].range;
        let syn = self.syntax[doc].as_ref()?;
        let mut guards: Vec<_> = syn
            .cond_ranges
            .matches(at)
            .into_iter()
            .map(|i| &syn.conds[i])
            .filter(|c| f.start <= c.range.start && c.range.end <= f.end)
            .collect();
        guards.sort_by_key(|c| (c.range.start, std::cmp::Reverse(c.range.end)));
        (!guards.is_empty()).then(|| guards.into_iter().map(Guard::from_cond).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::path_at;

    #[test]
    fn path_at_splits_only_on_char_boundaries() {
        let line = "모듈\u{301}::f";
        assert_eq!(path_at(line, line.len() - 1), Some(("f", "f")));
        let line = "。모듈::f";
        assert_eq!(path_at(line, line.len() - 1), Some(("모듈", "f")));
    }
}
