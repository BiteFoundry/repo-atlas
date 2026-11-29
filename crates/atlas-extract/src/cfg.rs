//! Rust `#[cfg(...)]` predicate parsing and 3-valued evaluation (`True` / `False` / `Unknown`),
//! plus parsing of `rustc --print=cfg` output and Cargo target specs.
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use syn::parse::{Parse, ParseStream};

/// Kleene 3-valued logic for evaluating `#[cfg(...)]` under possibly incomplete environments
/// (for example, custom `build.rs` cfgs or an external SCIP index whose target cfg is unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    True,
    False,
    Unknown,
}

impl std::ops::Not for Tri {
    type Output = Self;

    fn not(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
        }
    }
}

impl Tri {
    pub fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::False, _) | (_, Self::False) => Self::False,
            (Self::True, Self::True) => Self::True,
            _ => Self::Unknown,
        }
    }

    pub fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::True, _) | (_, Self::True) => Self::True,
            (Self::False, Self::False) => Self::False,
            _ => Self::Unknown,
        }
    }
}

/// A parsed `#[cfg(...)]` predicate tree.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CfgExpr {
    True,
    False,
    Flag(String),
    KeyValue(String, String),
    All(Vec<CfgExpr>),
    Any(Vec<CfgExpr>),
    Not(Box<CfgExpr>),
    Unknown,
}

impl CfgExpr {
    /// Conjunction of `exprs`, simplifying trivial cases (`[]` → `True`, `[x]` → `x`).
    pub fn all(exprs: impl IntoIterator<Item = CfgExpr>) -> Self {
        let mut out = Vec::new();
        for e in exprs {
            match e {
                Self::True => {}
                Self::False => return Self::False,
                Self::All(inner) => out.extend(inner),
                other => out.push(other),
            }
        }
        match out.len() {
            0 => Self::True,
            1 => out.pop().expect("single"),
            _ => Self::All(out),
        }
    }

    /// Disjunction of `exprs`, simplifying trivial cases (`[]` → `False`, `[x]` → `x`).
    pub fn any(exprs: impl IntoIterator<Item = CfgExpr>) -> Self {
        let mut out = Vec::new();
        for e in exprs {
            match e {
                Self::False => {}
                Self::True => return Self::True,
                Self::Any(inner) => out.extend(inner),
                other => out.push(other),
            }
        }
        match out.len() {
            0 => Self::False,
            1 => out.pop().expect("single"),
            _ => Self::Any(out),
        }
    }

    pub fn is_unconditional(&self) -> bool {
        matches!(self, Self::True)
    }

    /// Evaluates this predicate under `ctx`.
    pub fn eval(&self, ctx: &CfgContext<'_>) -> Tri {
        match self {
            Self::True => Tri::True,
            Self::False => Tri::False,
            Self::Unknown => Tri::Unknown,
            Self::Not(inner) => !inner.eval(ctx),
            Self::All(list) => list.iter().fold(Tri::True, |acc, e| acc.and(e.eval(ctx))),
            Self::Any(list) => list.iter().fold(Tri::False, |acc, e| acc.or(e.eval(ctx))),
            Self::Flag(name) => eval_flag(name, ctx),
            Self::KeyValue(key, val) => eval_kv(key, val, ctx),
        }
    }
}

/// Built-in compiler/target cfg flags where absence from `rustc --print=cfg` proves `False`.
const BUILTIN_FLAGS: &[&str] = &[
    "windows",
    "unix",
    "debug_assertions",
    "doctest",
    "miri",
    "proc_macro",
    "ub_checks",
    "overflow_checks",
];

/// Built-in compiler/target cfg keys where absence of `(key, val)` from `rustc --print=cfg`
/// proves `False`.
const BUILTIN_KEYS: &[&str] = &[
    "target_arch",
    "target_os",
    "target_env",
    "target_abi",
    "target_family",
    "target_endian",
    "target_pointer_width",
    "target_vendor",
    "target_feature",
    "target_has_atomic",
    "target_has_atomic_equal_alignment",
    "target_has_atomic_load_store",
    "target_has_atomic_primitive_alignment",
    "panic",
    "sanitize",
    "fmt_debug",
    "relocation_model",
];

fn eval_flag(name: &str, ctx: &CfgContext<'_>) -> Tri {
    match name {
        "true" => Tri::True,
        "false" => Tri::False,
        "test" => {
            if ctx.test {
                Tri::True
            } else {
                Tri::False
            }
        }
        other => match ctx.target {
            Some(t) if t.flags.contains(other) => Tri::True,
            Some(_) if BUILTIN_FLAGS.contains(&other) => Tri::False,
            _ => Tri::Unknown,
        },
    }
}

fn eval_kv(key: &str, val: &str, ctx: &CfgContext<'_>) -> Tri {
    if key == "feature" {
        return match ctx.features {
            Some(feats) => {
                if feats.contains(val) {
                    Tri::True
                } else {
                    Tri::False
                }
            }
            None => Tri::Unknown,
        };
    }
    match ctx.target {
        Some(t) if t.values.get(key).is_some_and(|vs| vs.contains(val)) => Tri::True,
        Some(_) if BUILTIN_KEYS.contains(&key) => Tri::False,
        _ => Tri::Unknown,
    }
}

/// Active compiler/target cfg set, typically parsed from `rustc --print=cfg`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetCfg {
    pub flags: BTreeSet<String>,
    pub values: BTreeMap<String, BTreeSet<String>>,
}

impl TargetCfg {
    /// Parses lines emitted by `rustc --print=cfg` (`windows`, `target_os="windows"`, …).
    pub fn from_rustc_print_cfg(output: &str) -> Self {
        let mut cfg = Self::default();
        for raw in output.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim().to_string();
                let val = unquote_cfg_value(v.trim());
                if !key.is_empty() {
                    cfg.values.entry(key).or_default().insert(val);
                }
            } else {
                cfg.flags.insert(line.to_string());
            }
        }
        cfg
    }

    /// Merges `--cfg <spec>` entries from `RUSTFLAGS` (space-separated) or
    /// `CARGO_ENCODED_RUSTFLAGS` (`\x1f`-separated).
    pub fn apply_rustflags(&mut self, args: impl IntoIterator<Item = String>) {
        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            let spec = if arg == "--cfg" {
                iter.next()
            } else {
                arg.strip_prefix("--cfg=").map(String::from)
            };
            let Some(spec) = spec else { continue };
            let spec = spec.trim();
            if spec.is_empty() {
                continue;
            }
            if let Some((k, v)) = spec.split_once('=') {
                let key = k.trim().to_string();
                let val = unquote_cfg_value(v.trim());
                if !key.is_empty() {
                    self.values.entry(key).or_default().insert(val);
                }
            } else {
                self.flags.insert(spec.to_string());
            }
        }
    }
}

fn unquote_cfg_value(s: &str) -> String {
    if let Ok(lit) = syn::parse_str::<syn::LitStr>(s) {
        return lit.value();
    }
    s.trim_matches('"').to_string()
}

/// Evaluation environment for a single package in a build mode (product or test).
#[derive(Debug, Clone, Copy)]
pub struct CfgContext<'a> {
    pub test: bool,
    pub features: Option<&'a BTreeSet<String>>,
    pub target: Option<&'a TargetCfg>,
}

impl<'a> CfgContext<'a> {
    /// Evaluates a Cargo dependency `target` string (`"cfg(unix)"` or a target triple like
    /// `"x86_64-pc-windows-msvc"`).
    pub fn eval_target_spec(&self, spec: &str, target_triple: Option<&str>) -> Tri {
        let trimmed = spec.trim();
        if let Some(expr) = parse_target_cfg_spec(trimmed) {
            return expr.eval(self);
        }
        match target_triple {
            Some(triple) => {
                if triple == trimmed {
                    Tri::True
                } else {
                    Tri::False
                }
            }
            None => Tri::Unknown,
        }
    }
}

/// Parses a Cargo `[target.'cfg(...)']` specification string into a [`CfgExpr`].
pub fn parse_target_cfg_spec(spec: &str) -> Option<CfgExpr> {
    let inner = spec
        .trim()
        .strip_prefix("cfg")?
        .trim_start()
        .strip_prefix('(')?
        .strip_suffix(')')?;
    Some(parse_cfg_str(inner))
}

/// Parses the body inside `cfg(...)` from a string.
pub fn parse_cfg_str(body: &str) -> CfgExpr {
    match syn::parse_str::<CfgExpr>(body) {
        Ok(expr) => expr,
        Err(_) => CfgExpr::Unknown,
    }
}

/// Parses the body inside `#[cfg(...)]` from a token stream.
pub fn parse_cfg_tokens(tokens: proc_macro2::TokenStream) -> CfgExpr {
    match syn::parse2::<CfgExpr>(tokens) {
        Ok(expr) => expr,
        Err(_) => CfgExpr::Unknown,
    }
}

/// Extracts all `#[cfg(...)]` / `#![cfg(...)]` predicates from a list of `syn::Attribute`s.
pub fn from_syn_attrs(attrs: &[syn::Attribute]) -> Vec<CfgExpr> {
    let mut out = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("cfg") {
            continue;
        }
        if let syn::Meta::List(list) = &attr.meta {
            out.push(parse_cfg_tokens(list.tokens.clone()));
        }
    }
    out
}

/// Extracts all `#[cfg(...)]` / `#![cfg(...)]` predicates from raw attribute source text
/// (such as `source::Item::attrs`).
pub fn parse_attrs_str(attrs_text: &str) -> Vec<CfgExpr> {
    if !attrs_text.contains("cfg") {
        return Vec::new();
    }
    struct AttrList(Vec<syn::Attribute>);
    impl Parse for AttrList {
        fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
            let mut attrs = Vec::new();
            while !input.is_empty() {
                if input.peek(syn::Token![#]) && input.peek2(syn::Token![!]) {
                    attrs.extend(syn::Attribute::parse_inner(input)?);
                } else if input.peek(syn::Token![#]) {
                    attrs.extend(syn::Attribute::parse_outer(input)?);
                } else {
                    break;
                }
            }
            Ok(Self(attrs))
        }
    }
    match syn::parse_str::<AttrList>(attrs_text) {
        Ok(list) => from_syn_attrs(&list.0),
        Err(_) => Vec::new(),
    }
}

impl Parse for CfgExpr {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        if input.peek(syn::LitBool) {
            let b: syn::LitBool = input.parse()?;
            return Ok(if b.value { Self::True } else { Self::False });
        }
        let ident: syn::Ident = input.parse()?;
        let name = ident.to_string();
        if input.peek(syn::token::Paren) {
            let content;
            syn::parenthesized!(content in input);
            match name.as_str() {
                "all" => {
                    let list = content.parse_terminated(CfgExpr::parse, syn::Token![,])?;
                    Ok(Self::all(list))
                }
                "any" => {
                    let list = content.parse_terminated(CfgExpr::parse, syn::Token![,])?;
                    Ok(Self::any(list))
                }
                "not" => {
                    let inner: CfgExpr = content.parse()?;
                    let _ = content.parse::<Option<syn::Token![,]>>();
                    Ok(Self::Not(Box::new(inner)))
                }
                _ => {
                    let _: proc_macro2::TokenStream = content.parse()?;
                    Ok(Self::Unknown)
                }
            }
        } else if input.peek(syn::Token![=]) {
            let _: syn::Token![=] = input.parse()?;
            let val: syn::LitStr = input.parse()?;
            Ok(Self::KeyValue(name, val.value()))
        } else {
            Ok(Self::Flag(name))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parses_and_evaluates_compound_cfgs() {
        let target = TargetCfg::from_rustc_print_cfg(
            "debug_assertions\nwindows\ntarget_os=\"windows\"\ntarget_arch=\"x86_64\"\n",
        );
        let no_feat = BTreeSet::new();
        let with_testing = set(&["testing"]);
        let prod_off = CfgContext {
            test: false,
            features: Some(&no_feat),
            target: Some(&target),
        };
        let prod_on = CfgContext {
            test: false,
            features: Some(&with_testing),
            target: Some(&target),
        };
        let test_ctx = CfgContext {
            test: true,
            features: Some(&no_feat),
            target: Some(&target),
        };

        let any_test_testing = parse_cfg_str(r#"any(test, feature = "testing")"#);
        assert_eq!(any_test_testing.eval(&prod_off), Tri::False);
        assert_eq!(any_test_testing.eval(&prod_on), Tri::True);
        assert_eq!(any_test_testing.eval(&test_ctx), Tri::True);

        let compound = parse_cfg_str(
            r#"all(any(test, feature = "testing"), not(feature = "disabled"), windows)"#,
        );
        assert_eq!(compound.eval(&prod_off), Tri::False);
        assert_eq!(compound.eval(&prod_on), Tri::True);
        assert_eq!(compound.eval(&test_ctx), Tri::True);

        let unix_only = parse_cfg_str(r#"all(unix, feature = "testing")"#);
        assert_eq!(unix_only.eval(&prod_off), Tri::False);
        assert_eq!(unix_only.eval(&prod_on), Tri::False);

        // Custom build.rs cfg stays Unknown; `all(custom, false)` is still False while
        // `any(custom, false)` stays Unknown.
        let custom_and_dev = parse_cfg_str(r#"all(my_build_cfg, feature = "testing")"#);
        assert_eq!(custom_and_dev.eval(&prod_off), Tri::False);
        let custom_or_dev = parse_cfg_str(r#"any(my_build_cfg, feature = "testing")"#);
        assert_eq!(custom_or_dev.eval(&prod_off), Tri::Unknown);
        assert_eq!(custom_or_dev.eval(&prod_on), Tri::True);

        // Unknown features (old workspace.json): `cfg(test)` is still False, `feature` is Unknown.
        let unknown_feats = CfgContext {
            test: false,
            features: None,
            target: None,
        };
        assert_eq!(parse_cfg_str("test").eval(&unknown_feats), Tri::False);
        assert_eq!(any_test_testing.eval(&unknown_feats), Tri::Unknown);
        assert_eq!(
            parse_cfg_str(r#"all(test, feature = "testing")"#).eval(&unknown_feats),
            Tri::False
        );

        // Rust 1.88+ boolean cfg literals and raw strings.
        assert_eq!(parse_cfg_str("true").eval(&unknown_feats), Tri::True);
        assert_eq!(parse_cfg_str("false").eval(&unknown_feats), Tri::False);
        assert_eq!(
            parse_cfg_str(r#"feature = r"testing""#).eval(&prod_on),
            Tri::True
        );
    }

    #[test]
    fn parses_attr_strings_and_target_specs() {
        let attrs = parse_attrs_str(
            "#[doc = \"hi\"]\n#[cfg(any(test, feature = \"testing\"))]\n#[cfg(not(feature = \"off\"))]\n",
        );
        assert_eq!(attrs.len(), 2);
        let combined = CfgExpr::all(attrs);
        let none = BTreeSet::new();
        let ctx = CfgContext {
            test: false,
            features: Some(&none),
            target: None,
        };
        assert_eq!(combined.eval(&ctx), Tri::False);

        let win = TargetCfg::from_rustc_print_cfg("windows\ntarget_os=\"windows\"\n");
        let wctx = CfgContext {
            test: false,
            features: Some(&none),
            target: Some(&win),
        };
        assert_eq!(
            wctx.eval_target_spec("cfg(unix)", Some("x86_64-pc-windows-msvc")),
            Tri::False
        );
        assert_eq!(
            wctx.eval_target_spec("cfg(windows)", Some("x86_64-pc-windows-msvc")),
            Tri::True
        );
        assert_eq!(
            wctx.eval_target_spec("x86_64-pc-windows-msvc", Some("x86_64-pc-windows-msvc")),
            Tri::True
        );
        assert_eq!(
            wctx.eval_target_spec("x86_64-unknown-linux-gnu", Some("x86_64-pc-windows-msvc")),
            Tri::False
        );
    }

    #[test]
    fn rustflags_cfg_merges_into_target_cfg() {
        let mut t = TargetCfg::from_rustc_print_cfg("windows\n");
        t.apply_rustflags(vec![
            "-C".into(),
            "opt-level=2".into(),
            "--cfg".into(),
            "custom_flag".into(),
            "--cfg=mode=\"fast\"".into(),
        ]);
        assert!(t.flags.contains("custom_flag"));
        assert!(t.values["mode"].contains("fast"));
    }
}
