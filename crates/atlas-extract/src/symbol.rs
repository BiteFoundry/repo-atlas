//! SCIP symbols as rust-analyzer writes them: `rust-analyzer cargo <package> <version> <descriptors>`.
//! A function's id and display name come from its descriptors, so they stay the same across
//! commits as long as the function keeps its path.

/// One descriptor of a symbol (SCIP grammar: namespace `/`, type `#`, term `.`, meta `:`,
/// macro `!`, method `(…).`, type parameter `[…]`, parameter `(…)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Desc {
    Namespace(String),
    Type(String),
    Term(String),
    Meta(String),
    Macro(String),
    Method(String, String),
    TypeParam(String),
    Param(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub package: String,
    pub descriptors: Vec<Desc>,
}

fn name(s: &str) -> Option<(String, &str)> {
    if let Some(mut rest) = s.strip_prefix('`') {
        let mut out = String::new();
        loop {
            // two backticks are one in the name
            let (part, after) = rest.split_once('`')?;
            out.push_str(part);
            let Some(more) = after.strip_prefix('`') else {
                return Some((out, after));
            };
            out.push('`');
            rest = more;
        }
    }
    let other = |c: char| !(c.is_alphanumeric() || matches!(c, '_' | '+' | '-' | '$'));
    // nearly every name is ASCII, and ends at an ASCII character
    let ascii = s
        .bytes()
        .position(|b| !b.is_ascii() || other(char::from(b)))
        .unwrap_or(s.len());
    let end = match s.as_bytes().get(ascii) {
        Some(b) if !b.is_ascii() => s[ascii..].find(other).map_or(s.len(), |i| ascii + i),
        _ => ascii,
    };
    (end > 0).then(|| (s[..end].to_string(), &s[end..]))
}

fn descriptors(mut s: &str) -> Option<Vec<Desc>> {
    let mut out = Vec::new();
    while !s.is_empty() {
        if let Some(rest) = s.strip_prefix('[') {
            let (n, rest) = name(rest)?;
            s = rest.strip_prefix(']')?;
            out.push(Desc::TypeParam(n));
            continue;
        }
        if let Some(rest) = s.strip_prefix('(') {
            let (n, rest) = name(rest)?;
            s = rest.strip_prefix(')')?;
            out.push(Desc::Param(n));
            continue;
        }
        let (n, rest) = name(s)?;
        let mut it = rest.chars();
        let d = match it.next()? {
            '/' => Desc::Namespace(n),
            '#' => Desc::Type(n),
            '.' => Desc::Term(n),
            ':' => Desc::Meta(n),
            '!' => Desc::Macro(n),
            '(' => {
                let close = rest.find(')')?;
                let dis = rest[1..close].to_string();
                s = rest[close + 1..].strip_prefix('.')?;
                out.push(Desc::Method(n, dis));
                continue;
            }
            _ => return None,
        };
        s = it.as_str();
        out.push(d);
    }
    Some(out)
}

/// The package of a symbol that [`Symbol::parse`] reads, without reading the descriptors.
pub fn package_of(s: &str) -> Option<&str> {
    s.split(' ').nth(2)
}

impl Symbol {
    /// `None` for local symbols and anything not in the shape rust-analyzer writes.
    pub fn parse(s: &str) -> Option<Self> {
        let mut parts = s.splitn(5, ' ');
        let (_scheme, _manager, package, _version, rest) = (
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
        );
        if package.is_empty() || s.starts_with("local ") {
            return None;
        }
        Some(Self {
            package: package.to_string(),
            descriptors: descriptors(rest)?,
        })
    }

    /// For `impl#[Type][Trait]method().`: the type and trait as written (trait may be absent).
    pub fn impl_of(&self) -> Option<(&str, Option<&str>)> {
        let i = self
            .descriptors
            .iter()
            .position(|d| matches!(d, Desc::Type(t) if t == "impl"))?;
        match &self.descriptors[i + 1..] {
            [
                Desc::TypeParam(ty),
                Desc::TypeParam(tr),
                Desc::Method(..),
                ..,
            ] => Some((ty, Some(tr))),
            [Desc::TypeParam(ty), Desc::Method(..), ..] => Some((ty, None)),
            _ => None,
        }
    }

    /// The method name when the symbol ends in a method.
    pub fn method(&self) -> Option<&str> {
        match self.descriptors.last() {
            Some(Desc::Method(m, _)) => Some(m),
            _ => None,
        }
    }

    /// For a trait method (`Trait#method().`): the trait's name.
    pub fn owner_type(&self) -> Option<&str> {
        match self.descriptors.iter().rev().nth(1) {
            Some(Desc::Type(t)) if t != "impl" => Some(t),
            _ => None,
        }
    }

    /// Module path inside the crate, the namespaces before the item.
    fn modules(&self) -> Vec<&str> {
        self.descriptors
            .iter()
            .take_while(|d| matches!(d, Desc::Namespace(_)))
            .map(|d| match d {
                Desc::Namespace(n) => n.as_str(),
                _ => unreachable!(),
            })
            .collect()
    }

    /// Path segments after the modules, as Rust would write them: `Type::method`,
    /// `<Type as Trait>::method`, `outer::inner`.
    pub fn item_path(&self) -> String {
        let rest = &self.descriptors[self.modules().len()..];
        let mut segs: Vec<String> = Vec::new();
        let mut i = 0;
        while i < rest.len() {
            match &rest[i] {
                Desc::Type(t) if t == "impl" => {
                    let ty = match rest.get(i + 1) {
                        Some(Desc::TypeParam(t)) => t.clone(),
                        _ => "impl".into(),
                    };
                    match rest.get(i + 2) {
                        Some(Desc::TypeParam(tr)) => {
                            segs.push(format!("<{ty} as {tr}>"));
                            i += 3;
                        }
                        _ => {
                            segs.push(ty);
                            i += 2;
                        }
                    }
                    continue;
                }
                Desc::Type(t)
                | Desc::Namespace(t)
                | Desc::Term(t)
                | Desc::Macro(t)
                | Desc::Meta(t) => segs.push(t.clone()),
                Desc::Method(m, dis) => segs.push(if dis.is_empty() {
                    m.clone()
                } else {
                    format!("{m}{dis}")
                }),
                Desc::TypeParam(_) | Desc::Param(_) => {}
            }
            i += 1;
        }
        segs.join("::")
    }

    /// `shop_core::log::event`, `shop_core::<MemStore as Store>::get`: the crate name with `_`, the
    /// module path and the item path.
    pub fn path(&self) -> String {
        let mut segs = vec![self.package.replace('-', "_")];
        segs.extend(self.modules().into_iter().map(str::to_string));
        segs.push(self.item_path());
        segs.join("::")
    }

    /// The path inside the crate, without the crate name (test names: `tests::it_works`).
    pub fn crate_path(&self) -> String {
        let mut segs: Vec<String> = self.modules().into_iter().map(str::to_string).collect();
        segs.push(self.item_path());
        segs.join("::")
    }

    /// The innermost module the item is in.
    pub fn module(&self) -> Option<&str> {
        self.modules().last().copied()
    }

    /// What the viewer shows: `Type::method` for methods, the bare name for functions.
    pub fn display(&self) -> String {
        let m = match self.descriptors.last() {
            Some(Desc::Method(m, _)) => m.clone(),
            // a function an attribute macro turned into a type, or a proc-macro function
            // (`#[proc_macro_derive(Name)]` is written as `Name:`)
            Some(Desc::Type(t) | Desc::Meta(t) | Desc::Macro(t))
                if self.descriptors.len() == self.modules().len() + 1 =>
            {
                t.clone()
            }
            _ => String::new(),
        };
        if let Some((ty, _)) = self.impl_of() {
            return format!("{}::{m}", short_type(ty));
        }
        match self.owner_type() {
            Some(t) => format!("{t}::{m}"),
            None => m,
        }
    }
}

/// `Result<T, E>` → `Result`, `&'a Foo` stays as written apart from generics.
pub fn short_type(ty: &str) -> &str {
    ty.split('<').next().unwrap_or(ty).trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Symbol {
        Symbol::parse(s).unwrap_or_else(|| panic!("parse {s}"))
    }

    #[test]
    fn functions_methods_and_impls() {
        let f = p("rust-analyzer cargo shop-core 0.1.0 log/event().");
        assert_eq!(
            (f.path(), f.display(), f.crate_path()),
            (
                "shop_core::log::event".into(),
                "event".into(),
                "log::event".into()
            )
        );
        let m = p("rust-analyzer cargo shop-core 0.1.0 impl#[MemStore][Store]get().");
        assert_eq!(
            (m.path(), m.display()),
            (
                "shop_core::<MemStore as Store>::get".into(),
                "MemStore::get".into()
            )
        );
        assert_eq!(m.impl_of(), Some(("MemStore", Some("Store"))));
        let inh = p("rust-analyzer cargo shop-core 0.1.0 impl#[FileStore]read_all().");
        assert_eq!(
            (inh.path(), inh.display()),
            (
                "shop_core::FileStore::read_all".into(),
                "FileStore::read_all".into()
            )
        );
        let tm = p("rust-analyzer cargo shop-core 0.1.0 Store#get().");
        assert_eq!(
            (tm.owner_type(), tm.display()),
            (Some("Store"), "Store::get".into())
        );
        let g = p(
            "rust-analyzer cargo anyhow 1.0.104 context/impl#[`Result<T, E>`][`Context<T, E>`]with_context().",
        );
        assert_eq!(g.display(), "Result::with_context");
        assert_eq!(
            g.path(),
            "anyhow::context::<Result<T, E> as Context<T, E>>::with_context"
        );
        let std = p(
            "rust-analyzer cargo std https://github.com/rust-lang/rust/library/std process/impl#[Command]spawn().",
        );
        assert_eq!(std.package, "std");
        assert!(Symbol::parse("local 12").is_none());
        // actix-web's #[get] turns the function into a unit struct of the same name
        let h = p("rust-analyzer cargo svc-web 0.1.0 admin/restock#");
        assert_eq!(
            (h.path(), h.display()),
            ("svc_web::admin::restock".into(), "restock".into())
        );
        // names beyond ASCII, and a backtick in an escaped one
        assert_eq!(name("한글a_1가/x"), Some(("한글a_1가".into(), "/x")));
        assert_eq!(name("ab→c"), Some(("ab".into(), "→c")));
        assert_eq!(name("`a``한 b`#"), Some(("a`한 b".into(), "#")));
        assert_eq!((name("`a``"), name("→"), name("")), (None, None, None));
        // #[proc_macro_derive(DebugNoInline)] and #[proc_macro_attribute] functions
        let d = p("rust-analyzer cargo uv-macros 0.0.99 DebugNoInline:");
        assert_eq!(
            (d.path(), d.display()),
            ("uv_macros::DebugNoInline".into(), "DebugNoInline".into())
        );
        let a = p("rust-analyzer cargo uv-macros 0.0.99 attr_hidden:");
        assert_eq!(a.display(), "attr_hidden");
    }
}
