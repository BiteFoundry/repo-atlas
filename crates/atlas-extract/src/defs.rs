use crate::index::{Index, Kind, Pos, Range, Sym};
use crate::modules::{DocModules, in_test_dir};
use crate::report::BuildReport;
use crate::sites::site_cfg_context;
use crate::symbol::Symbol;
use crate::workspace::Workspace;
use crate::{cfg, index, source, symbol, syntax, workspace};
use atlas_common::par;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// part of the call graph
    Graph,
    /// a `#[test]` function
    Test,
    /// other code that only tests use
    TestOnly,
}

#[derive(Debug)]
pub(super) struct Def {
    pub(super) symbol: Sym,
    pub(super) sym: Symbol,
    pub(super) doc: usize,
    /// where the name is written
    pub(super) at: Pos,
    pub(super) range: Range,
    pub(super) item: source::Item,
    pub(super) role: Role,
    pub(super) integration: bool,
    /// effective `#[cfg(...)]` gating this definition (from module chain, file, impl, and item)
    pub(super) cfg: cfg::CfgExpr,
}

pub(super) fn is_test_attr(attrs: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"#\[\s*(?:[A-Za-z_][\w]*::)*test\b").expect("pattern"))
        .is_match(attrs)
}

/// Built-in standard library traits that `#[derive(...)]` can generate impls for.
pub(super) const STD_DERIVE_TRAITS: [&str; 9] = [
    "Clone",
    "Copy",
    "Debug",
    "Default",
    "Eq",
    "Hash",
    "Ord",
    "PartialEq",
    "PartialOrd",
];

pub(super) type TypeKey = (String, String, String);

pub(super) fn desc_prefix_key(descs: &[symbol::Desc]) -> String {
    let mut out = String::new();
    for d in descs {
        match d {
            symbol::Desc::Namespace(s) => {
                out.push_str(s);
                out.push('/');
            }
            symbol::Desc::Type(s) => {
                out.push_str(s);
                out.push('#');
            }
            symbol::Desc::Method(m, dis) => {
                out.push_str(m);
                out.push('(');
                out.push_str(dis);
                out.push_str(").");
            }
            symbol::Desc::Term(s) => {
                out.push_str(s);
                out.push('.');
            }
            symbol::Desc::Meta(s) => {
                out.push_str(s);
                out.push(':');
            }
            symbol::Desc::Macro(s) => {
                out.push_str(s);
                out.push('!');
            }
            symbol::Desc::TypeParam(s) => {
                out.push('[');
                out.push_str(s);
                out.push(']');
            }
            symbol::Desc::Param(s) => {
                out.push('(');
                out.push_str(s);
                out.push(')');
            }
        }
    }
    out
}

pub(super) fn visit_derives(attr: &syn::Attribute, mut visit: impl FnMut(&syn::Ident)) {
    let mut record = |meta: syn::meta::ParseNestedMeta<'_>| {
        if let Some(seg) = meta.path.segments.last() {
            visit(&seg.ident);
        }
        Ok(())
    };
    if attr.path().is_ident("derive") {
        let _ = attr.parse_nested_meta(record);
    } else if attr.path().is_ident("cfg_attr") {
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("derive") {
                let _ = meta.parse_nested_meta(&mut record);
            } else if meta.input.peek(syn::token::Paren) {
                let content;
                let _ = syn::parenthesized!(content in meta.input);
                let _: proc_macro2::TokenStream = content.parse()?;
            } else if meta.input.peek(syn::Token![=]) {
                let _ = meta.value()?.parse::<syn::Expr>();
            }
            Ok(())
        });
    }
}

/// Collects the last path segment of every trait inside `#[derive(...)]` and
/// `#[cfg_attr(..., derive(...))]` on a struct, enum or union item.
fn derived_traits(code: &str) -> Vec<String> {
    let attrs = match syn::parse_str::<syn::Item>(code) {
        Ok(syn::Item::Struct(s)) => s.attrs,
        Ok(syn::Item::Enum(e)) => e.attrs,
        Ok(syn::Item::Union(u)) => u.attrs,
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for attr in &attrs {
        visit_derives(attr, |name| out.push(name.to_string()));
    }
    out
}

/// Whether a signature or declaration head names a `const` or `static` item.
pub(super) fn is_const_or_static_sig(sig: &str) -> bool {
    let before_eq = sig.split('=').next().unwrap_or(sig);
    let no_path = before_eq.replace("::", " ");
    let head = no_path.split(':').next().unwrap_or(&no_path);
    head.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|w| w == "const" || w == "static")
}

/// What the definitions pass found besides the functions themselves.
pub(super) struct Collected<'a> {
    pub(super) defs: Vec<Def>,
    /// non-test const, static and type symbols, which tests may reach instead of a function
    pub(super) prod_non_fn_symbols: HashSet<&'a str>,
    /// standard traits derived on workspace types
    pub(super) derived_types: HashMap<TypeKey, HashSet<String>>,
}

/// What one document gives [`collect_defs`].
#[derive(Default)]
struct DocDefs<'a> {
    defs: Vec<Def>,
    prod_non_fn_symbols: Vec<&'a str>,
    /// standard traits derived on a workspace type
    derived: Vec<(TypeKey, Vec<String>)>,
    unreadable: Vec<String>,
    trait_declarations: usize,
}

/// The SCIP function (including attribute-macro rewrites) and its narrowed source item.
pub(super) fn indexed_function(
    def: &index::Def,
    kind: Kind,
    members: &HashSet<&str>,
    syn: Option<&syntax::Syntax>,
    lines: &[&str],
) -> Option<(Symbol, Range, Option<source::Item>)> {
    if !kind.is_function() && !syn.is_some_and(|s| s.is_fn_at(def.at)) {
        return None;
    }
    let sym = Symbol::parse(&def.symbol)?;
    if !members.contains(sym.package.as_str()) {
        return None;
    }
    let range = syn
        .and_then(|s| s.narrow(def.at, def.range))
        .unwrap_or(def.range);
    Some((sym, range, source::cut(lines, range)))
}

pub(super) struct DefInputs<'s, 'a> {
    pub(super) ix: &'a Index,
    pub(super) ws: &'s Workspace,
    pub(super) members: &'s HashSet<&'s str>,
    pub(super) texts: &'s [Option<String>],
    pub(super) syntax: &'s [Option<syntax::Syntax>],
    pub(super) cfg_modules: &'s HashMap<&'s str, Vec<cfg::CfgExpr>>,
    pub(super) modules: &'s DocModules,
    pub(super) test_dirs: &'s [String],
    pub(super) resolved: Option<&'s workspace::ResolvedFeatures>,
    pub(super) target_cfg: Option<&'s cfg::TargetCfg>,
}

/// Collects the functions of the workspace packages with their role (graph, test or test-only),
/// plus the derives and non-function symbols the later steps look at.
pub(super) fn collect_defs<'a>(
    input: DefInputs<'_, 'a>,
    report: &mut BuildReport,
) -> Collected<'a> {
    let DefInputs { ix, ws, texts, .. } = input;
    let dev_only = ws.dev_only_crates();
    let mut prod_non_fn_symbols: HashSet<&str> = HashSet::new();
    let mut derived_types: HashMap<TypeKey, HashSet<String>> = HashMap::new();
    let mut defs: Vec<Def> = Vec::new();
    // each document on its own, on several threads; put together in document order
    let per_doc = par::map(
        ix.documents.len(),
        |di| texts[di].as_ref().map_or(0, String::len),
        |di| input.document(di, &dev_only),
    );
    for o in per_doc {
        defs.extend(o.defs);
        prod_non_fn_symbols.extend(o.prod_non_fn_symbols);
        for (k, v) in o.derived {
            derived_types.entry(k).or_default().extend(v);
        }
        report.unreadable.extend(o.unreadable);
        report.trait_declarations += o.trait_declarations;
    }
    Collected {
        defs,
        prod_non_fn_symbols,
        derived_types,
    }
}

impl<'a> DefInputs<'_, 'a> {
    fn eval_prod(&self, di: usize, pkg: &str, expr: &cfg::CfgExpr) -> bool {
        let Self {
            ws,
            modules,
            resolved,
            target_cfg,
            ..
        } = *self;
        let prod_ctx = cfg::CfgContext {
            test: false,
            features: resolved.and_then(|r| r.product.get(pkg)),
            target: target_cfg,
        };
        expr.eval(&prod_ctx) != cfg::Tri::False
            || resolved.is_some_and(|r| {
                if expr.eval(&cfg::CfgContext {
                    features: None,
                    ..prod_ctx
                }) == cfg::Tri::False
                {
                    return false;
                }
                r.per_program.iter().any(|prog| {
                    modules.units[di].iter().any(|(&unit, unit_cfg)| {
                        let features = prog.features.get(&ws.packages[unit.0].name);
                        let context = cfg::CfgContext {
                            features,
                            ..prod_ctx
                        };
                        prog.units.contains(&unit)
                            && unit_cfg.eval(&context) != cfg::Tri::False
                            && expr.eval(&context) != cfg::Tri::False
                    })
                })
            })
    }

    fn combine_cfg(&self, di: usize, symbol: &str, at: Pos, attrs: &str) -> cfg::CfgExpr {
        let Self {
            modules,
            cfg_modules,
            ..
        } = *self;
        let syn = self.syntax[di].as_ref();
        let mut parts = Vec::new();
        if !modules.cfgs[di].is_unconditional() {
            parts.push(modules.cfgs[di].clone());
        }
        if let Some(s) = syn {
            parts.extend(s.cfgs_at(at));
        }
        parts.extend(cfg::parse_attrs_str(attrs));
        parts.extend(
            symbol
                .match_indices('/')
                .filter_map(|(end, _)| cfg_modules.get(&symbol[..=end]))
                .flatten()
                .cloned(),
        );
        cfg::CfgExpr::all(parts)
    }

    fn document(&self, di: usize, dev_only: &HashSet<&str>) -> DocDefs<'a> {
        let Self {
            ix,
            ws,
            texts,
            modules,
            syntax,
            test_dirs,
            members,
            ..
        } = *self;
        let d = &ix.documents[di];
        let mut out = DocDefs::default();
        let Some(text) = &texts[di] else {
            return out;
        };
        let lines: Vec<&str> = text.lines().collect();
        let integration = ws.in_package(&d.path).starts_with("tests/");
        let test_file = modules.units[di].is_empty() && in_test_dir(test_dirs, &d.path);
        let pkg_name = ws.package_of(&d.path).map(|p| p.name.as_str());
        let dev_only_pkg = pkg_name.is_some_and(|n| dev_only.contains(n));
        let syn = syntax[di].as_ref();

        let test_only = integration || test_file || dev_only_pkg;
        for def in &d.defs {
            let kind = ix.kind(&def.symbol);
            // record derived standard traits on workspace types (N5) and non-test const/static/type
            // symbols (N4) before filtering to functions
            if kind == Kind::Type {
                record_derives(&mut out, def, members, &lines);
            }
            if !test_only
                && is_const_or_type(ix, kind, def, &lines)
                && let Some(sym) = Symbol::parse(&def.symbol)
                && members.contains(sym.package.as_str())
            {
                let attrs = source::cut(&lines, def.range)
                    .map(|it| it.attrs)
                    .unwrap_or_default();
                let item_cfg = self.combine_cfg(di, &def.symbol, def.at, &attrs);
                let pkg = pkg_name.unwrap_or(sym.package.as_str());
                if self.eval_prod(di, pkg, &item_cfg) {
                    out.prod_non_fn_symbols.push(&def.symbol);
                }
            }
            let Some((sym, range, item)) = indexed_function(def, kind, members, syn, &lines) else {
                continue;
            };
            let Some(item) = item else {
                out.unreadable
                    .push(format!("{}:{}", d.path, def.at.line + 1));
                continue;
            };
            if !item.code.trim_end().ends_with('}') {
                out.trait_declarations += 1;
                continue;
            }
            let def_cfg = self.combine_cfg(di, &def.symbol, def.at, &item.attrs);
            let pkg = pkg_name.unwrap_or(sym.package.as_str());
            let prod_active = self.eval_prod(di, pkg, &def_cfg);
            let role = if is_test_attr(&item.attrs) {
                Role::Test
            } else if test_only || !prod_active {
                Role::TestOnly
            } else {
                Role::Graph
            };
            out.defs.push(Def {
                symbol: def.symbol.clone(),
                sym,
                doc: di,
                at: def.at,
                range,
                item,
                role,
                integration,
                cfg: def_cfg,
            });
        }

        if !test_only && let Some(syn) = syn {
            self.recover_variants(di, syn, &lines, &mut out);
        }
        // the derives were read with syn: let proc-macro2 drop its copies of the items
        proc_macro2::extra::invalidate_current_thread_spans();
        out
    }

    // SCIP can index the test half of a cfg-switched function alone. Its matching
    // production declaration has the same symbol and a different source range.
    fn recover_variants(&self, di: usize, syn: &syntax::Syntax, lines: &[&str], out: &mut DocDefs) {
        let Self {
            ws,
            resolved,
            target_cfg,
            ..
        } = *self;
        let pkg = ws.package_of(&self.ix.documents[di].path);
        let pkg_name = pkg.map(|p| p.name.as_str());
        let test_ctx = site_cfg_context(pkg, resolved, target_cfg, true);
        let mut recovered = Vec::new();
        for variants in syn.cfg_functions.values() {
            let mut indexed = out
                .defs
                .iter()
                .filter(|d| variants.iter().any(|(at, _)| *at == d.at));
            let Some(twin) = indexed.next().filter(|d| d.role == Role::TestOnly) else {
                continue;
            };
            if indexed.next().is_some() {
                continue;
            }
            let pkg = pkg_name.unwrap_or(&twin.sym.package);
            for &(at, range) in variants.iter().filter(|(at, _)| *at != twin.at) {
                let def_cfg = self.combine_cfg(di, &twin.symbol, at, "");
                if !self.eval_prod(di, pkg, &def_cfg) || def_cfg.eval(&test_ctx) != cfg::Tri::False
                {
                    continue;
                }
                if let Some(item) = source::cut(lines, range) {
                    recovered.push(Def {
                        symbol: twin.symbol.clone(),
                        sym: twin.sym.clone(),
                        doc: di,
                        at,
                        range,
                        item,
                        role: Role::Graph,
                        integration: false,
                        cfg: def_cfg,
                    });
                }
            }
        }
        recovered.sort_by_key(|d| d.at);
        out.defs.extend(recovered);
    }
}

fn is_const_or_type(ix: &Index, kind: Kind, def: &index::Def, lines: &[&str]) -> bool {
    matches!(
        kind,
        Kind::Type | Kind::Variant | Kind::Constant | Kind::Static
    ) || (kind != Kind::Field
        && !kind.is_function()
        && def.symbol.ends_with('.')
        && !def.symbol.ends_with(").")
        && (ix
            .symbols
            .get(&def.symbol)
            .and_then(|info| info.sig.as_deref())
            .is_some_and(is_const_or_static_sig)
            || lines
                .get(def.at.line as usize)
                .is_some_and(|l| is_const_or_static_sig(l))))
}

fn record_derives(out: &mut DocDefs, def: &index::Def, members: &HashSet<&str>, lines: &[&str]) {
    if let Some(sym) = Symbol::parse(&def.symbol)
        && members.contains(sym.package.as_str())
        && let Some((symbol::Desc::Type(ty_name), prefix)) = sym.descriptors.split_last()
        && let Some(it) = source::cut(lines, def.range)
    {
        let std_derives: Vec<String> = derived_traits(&it.code)
            .into_iter()
            .filter(|t| STD_DERIVE_TRAITS.contains(&t.as_str()))
            .collect();
        if !std_derives.is_empty() {
            out.derived.push((
                (
                    sym.package.clone(),
                    desc_prefix_key(prefix),
                    ty_name.clone(),
                ),
                std_derives,
            ));
        }
    }
}
