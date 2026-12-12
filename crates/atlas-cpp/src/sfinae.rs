//! The subset of substitution failures that can be proved on a dependent call.
use clang::{Entity, EntityKind as E, Type, TypeKind as K};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum TypeClass {
    Integral,
    Floating,
    Bool,
    Enum,
    Pointer,
    Class(String),
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tribool {
    True,
    False,
    Unknown,
}

impl Tribool {
    fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::False, _) | (_, Self::False) => Self::False,
            (Self::True, other) | (other, Self::True) => other,
            _ => Self::Unknown,
        }
    }

    fn or(self, other: Self) -> Self {
        !(!self).and(!other)
    }
}

impl From<bool> for Tribool {
    fn from(value: bool) -> Self {
        if value { Self::True } else { Self::False }
    }
}

impl std::ops::Not for Tribool {
    type Output = Self;

    fn not(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
        }
    }
}

fn underlying_type(plain: &str, expr: Entity) -> bool {
    plain.ends_with(">::type")
        && (plain.starts_with("std::underlying_type<")
            || plain.starts_with("underlying_type<")
                && expr
                    .get_reference()
                    .unwrap_or(expr)
                    .get_children()
                    .iter()
                    .any(|c| std_template(c, &["underlying_type"])))
}

pub(super) struct TypeFacts {
    class: TypeClass,
    exact: Option<String>,
}

impl TypeFacts {
    pub(super) fn from_type(ty: Type, expr: Entity, preserve_cv: bool) -> Self {
        use TypeClass::*;
        let ty = ty.get_canonical_type();
        let name = ty.get_display_name();
        let plain = name
            .trim_start_matches("const ")
            .trim_start_matches("volatile ")
            .trim_start_matches("typename ");
        let class = match ty.get_kind() {
            K::Bool => Bool,
            _ if ty.is_integer() || plain == "char8_t" => Integral,
            K::Float | K::Double | K::LongDouble | K::Float128 | K::Half | K::Float16 => Floating,
            K::Enum => Enum,
            K::Pointer => Pointer,
            K::Record => Class(plain.to_owned()),
            _ if underlying_type(plain, expr) => {
                return Self {
                    class: Integral,
                    exact: None,
                };
            }
            _ => Unknown,
        };
        let exact = (class != Unknown
            && (preserve_cv || !ty.is_const_qualified() && !ty.is_volatile_qualified()))
        .then_some(name);
        Self { class, exact }
    }

    fn test(&self, name: &str) -> Tribool {
        use TypeClass::*;
        let arithmetic = matches!(self.class, Integral | Floating | Bool);
        match name {
            _ if self.class == Unknown => Tribool::Unknown,
            "is_integral" => matches!(self.class, Integral | Bool).into(),
            "is_floating_point" => (self.class == Floating).into(),
            "is_arithmetic" | "is_fundamental" => arithmetic.into(),
            "is_enum" => (self.class == Enum).into(),
            "is_pointer" => (self.class == Pointer).into(),
            _ => Tribool::Unknown,
        }
    }
}

pub(super) fn tokens(e: &Entity) -> Vec<String> {
    e.get_range().map_or_else(Vec::new, |r| {
        r.tokenize().iter().map(|t| t.get_spelling()).collect()
    })
}

pub(super) fn std_decl(e: Entity) -> bool {
    e.get_usr().is_some_and(|u| u.0.starts_with("c:@N@std@"))
}

fn std_template(c: &Entity, names: &[&str]) -> bool {
    let Some(r) = c.get_reference().filter(|_| c.get_kind() == E::TemplateRef) else {
        return false;
    };
    r.get_name().is_some_and(|n| names.contains(&n.as_str())) && std_decl(r)
        || r.get_kind() == E::TypeAliasTemplateDecl
            && r.get_children()
                .into_iter()
                .filter(|a| a.get_kind() == E::TypeAliasDecl)
                .any(|a| a.get_children().iter().any(|c| std_template(c, names)))
}

pub(super) fn enable_if<'tu>(e: &Entity<'tu>) -> Option<Entity<'tu>> {
    let children = e.get_children();
    // Clang exposes the condition before the default initializer, even for macros.
    children
        .iter()
        .find(|c| std_template(c, &["enable_if", "enable_if_t"]))?;
    children.into_iter().find(Entity::is_expression)
}

pub(super) fn evaluate<'tu>(
    expr: Entity<'tu>,
    bindings: &[(Entity<'tu>, TypeFacts)],
    defaults: &[Entity<'tu>],
    detects_failure: &impl Fn(Entity<'tu>) -> bool,
) -> Tribool {
    use Tribool::{False, True, Unknown};
    let children = expr.get_children();
    let eval = |child| evaluate(child, bindings, defaults, detects_failure);
    match (expr.get_kind(), children.as_slice()) {
        (E::UnexposedExpr | E::ParenExpr, [child]) => eval(*child),
        (E::UnaryOperator, [child]) if tokens(&expr).first().is_some_and(|s| s == "!") => {
            !eval(*child)
        }
        (E::BinaryOperator, [left, right]) => {
            let op = expr
                .get_name()
                .or_else(|| tokens(&expr).into_iter().nth(tokens(left).len()));
            match op.as_deref() {
                Some("&&") => eval(*left).and(eval(*right)),
                Some("||") => eval(*left).or(eval(*right)),
                _ => Unknown,
            }
        }
        (E::BoolLiteralExpr, _) => match tokens(&expr).first().map(String::as_str) {
            Some("true") => True,
            Some("false") => False,
            _ => Unknown,
        },
        (E::DeclRefExpr, _) => {
            if let Some(param) = expr.get_reference()
                && defaults.contains(&param)
                && let Some(init) = param.get_children().into_iter().find(Entity::is_expression)
            {
                return eval(init);
            }
            trait_value(&expr, &children, bindings, detects_failure)
        }
        _ => Unknown,
    }
}

fn trait_value<'tu>(
    expr: &Entity<'tu>,
    children: &[Entity<'tu>],
    bindings: &[(Entity<'tu>, TypeFacts)],
    detects_failure: &impl Fn(Entity<'tu>) -> bool,
) -> Tribool {
    let words = tokens(expr);
    let reference = children
        .iter()
        .find(|c| matches!(c.get_kind(), E::TemplateRef | E::OverloadedDeclRef));
    let parts = reference.and_then(|r| Some((r, r.get_name()?, trait_arguments(&words)?)));
    let Some((reference, name, (left, right))) = parts else {
        return Tribool::Unknown;
    };
    let resolve = |arg: &[String]| {
        bindings.iter().find_map(|(param, ty)| {
            (arg.len() == 1
                && param.get_name().as_ref() == arg.first()
                && children
                    .iter()
                    .any(|c| c.get_kind() == E::TypeRef && c.get_reference() == Some(*param)))
            .then_some(ty)
        })
    };
    let standard = reference.get_reference().is_some_and(std_decl)
        || reference
            .get_overloaded_declarations()
            .is_some_and(|ds| ds.into_iter().any(std_decl));
    let name = name.strip_suffix("_v").unwrap_or(&name);
    if standard && name == "is_same" {
        let exact = |words| {
            resolve(words)
                .and_then(|t| t.exact.clone())
                .or_else(|| builtin_name(words))
        };
        return same_type(exact(left), right.and_then(exact));
    }
    let Some(ty) = resolve(left) else {
        return Tribool::Unknown;
    };
    if standard && right.is_none() {
        return ty.test(name);
    }

    if right.is_none()
        && matches!(
            ty.class,
            TypeClass::Integral | TypeClass::Floating | TypeClass::Bool
        )
        && let Some(trait_) = reference.get_reference()
        && detects_failure(trait_)
    {
        return Tribool::False;
    }
    Tribool::Unknown
}

fn trait_arguments(words: &[String]) -> Option<(&[String], Option<&[String]>)> {
    let start = words.iter().position(|w| w == "<")?;
    let end = words.iter().rposition(|w| w == ">")?;
    let suffix = &words[end + 1..];
    if !(suffix.is_empty() || matches!(suffix, [sep, value] if sep == "::" && value == "value")) {
        return None;
    }
    let args = words.get(start + 1..end)?;
    Some(match args.iter().position(|w| w == ",") {
        Some(comma) => (&args[..comma], Some(&args[comma + 1..])),
        None => (args, None),
    })
}

fn same_type(left: Option<String>, right: Option<String>) -> Tribool {
    left.zip(right)
        .map_or(Tribool::Unknown, |(a, b)| (a == b).into())
}

fn builtin_name(words: &[String]) -> Option<String> {
    let name = words.join(" ");
    Some(match name.as_str() {
        "signed" | "signed int" => "int".into(),
        "unsigned" => "unsigned int".into(),
        "short int" | "long int" | "long long int" => name.strip_suffix(" int")?.into(),
        "bool" | "float" | "double" | "long double" | "char" | "signed char" | "unsigned char"
        | "wchar_t" | "char8_t" | "char16_t" | "char32_t" | "short" | "unsigned short" | "int"
        | "unsigned int" | "long" | "unsigned long" | "long long" | "unsigned long long" => name,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{Tribool::*, *};

    #[test]
    fn logical_operators_preserve_unknown() {
        assert_eq!(!Unknown, Unknown);
        assert_eq!(!True, False);
        assert_eq!(Unknown.and(False), False);
        assert_eq!(True.and(Unknown), Unknown);
        assert_eq!(Unknown.or(True), True);
        assert_eq!(False.or(Unknown), Unknown);
    }

    #[test]
    fn trait_categories_distinguish_bool_enum_pointer_and_unknown() {
        use TypeClass::*;
        for (class, arithmetic, integral, enum_, pointer) in [
            (Bool, True, True, False, False),
            (Integral, True, True, False, False),
            (Floating, True, False, False, False),
            (Enum, False, False, True, False),
            (Pointer, False, False, False, True),
            (Class("Box".into()), False, False, False, False),
            (
                Unknown,
                Tribool::Unknown,
                Tribool::Unknown,
                Tribool::Unknown,
                Tribool::Unknown,
            ),
        ] {
            let t = TypeFacts { class, exact: None };
            assert_eq!(t.test("is_arithmetic",), arithmetic);
            assert_eq!(t.test("is_fundamental",), arithmetic);
            assert_eq!(t.test("is_integral",), integral);
            assert_eq!(t.test("is_enum",), enum_);
            assert_eq!(t.test("is_pointer",), pointer);
            assert_eq!(t.test("custom",), Tribool::Unknown);
        }
    }

    #[test]
    fn only_exact_types_decide_is_same() {
        let int = Some("int".into());
        let signed = builtin_name(&["signed".into()]);
        assert_eq!(same_type(int.clone(), signed), True);
        assert_eq!(same_type(int.clone(), Some("long".into())), False);
        assert_eq!(same_type(int, None), Unknown);
    }
}
