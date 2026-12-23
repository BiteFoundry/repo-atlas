//! Concrete class template arguments and the predicates of dependent overloads.
use crate::parse::{class_of, member_base, member_name, origin, peel_type_param_name};
use crate::sorted_vec::SortedVec;
use atlas_model::fx::{FxHashMap, FxHashSet};
use clang::{Entity, EntityKind as E, EntityVisitResult, Type, TypeKind as K};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts(SortedVec<(String, usize, ConcreteArg)>);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
struct ConcreteArg {
    spelling: String,
    class: ArgClass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
enum ArgClass {
    Integral,
    Floating,
    Bool,
    Enum,
    Pointer,
    Class,
    Unknown,
}

impl Facts {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The concrete arguments of the repository class templates the type of `e` names.
    /// `usr_of`: the USR of a primary template when it is a repository class template.
    pub fn collect<'tu>(
        &mut self,
        e: Entity<'tu>,
        usr_of: &mut impl FnMut(Entity<'tu>) -> Option<String>,
    ) {
        let ty = match e.get_kind() {
            E::TypeAliasDecl | E::TypedefDecl => e.get_typedef_underlying_type(),
            E::ClassDecl
            | E::StructDecl
            | E::UnionDecl
            | E::VarDecl
            | E::FieldDecl
            | E::ParmDecl
            | E::CallExpr => e.get_type(),
            _ => return,
        };
        let receiver = (e.get_kind() == E::CallExpr)
            .then(|| e.get_reference()?.get_semantic_parent()?.get_type())
            .flatten();
        let mut types: Vec<_> = ty.into_iter().chain(receiver).collect();
        let mut seen = Vec::new();
        while let Some(t) = types.pop() {
            let t = t.get_canonical_type();
            if primitive(t.get_kind()) || seen.contains(&t) {
                continue;
            }
            seen.push(t);
            types.extend(t.get_pointee_type().or_else(|| t.get_element_type()));
            let Some(args) = t.get_template_argument_types() else {
                continue;
            };
            if let Some(usr) = t
                .get_declaration()
                .and_then(|d| d.get_template())
                .and_then(|d| usr_of(origin(d)))
            {
                for (i, arg) in args.iter().enumerate() {
                    if let Some(t) = arg.and_then(concrete_arg) {
                        self.0.insert((usr.clone(), i, t));
                    }
                }
            }
            types.extend(args.into_iter().flatten());
        }
    }
}

/// A builtin arithmetic type, `void` or `nullptr_t`: no pointee, element or template argument.
fn primitive(kind: K) -> bool {
    use K::*;
    matches!(
        kind,
        Void | Bool
            | CharS
            | CharU
            | SChar
            | UChar
            | WChar
            | Char16
            | Char32
            | Short
            | UShort
            | Int
            | UInt
            | Long
            | ULong
            | LongLong
            | ULongLong
            | Int128
            | UInt128
            | Half
            | Float16
            | Float
            | Double
            | LongDouble
            | Float128
            | Nullptr
    )
}

fn concrete_arg(t: Type<'_>) -> Option<ConcreteArg> {
    use ArgClass::*;
    let t = t.get_canonical_type();
    let kind = t.get_kind();
    let name = t.get_display_name();
    if matches!(kind, K::Dependent | K::Unexposed) || name.contains("type-parameter-") {
        return None;
    }
    let class = match kind {
        _ if t.is_volatile_qualified() => Unknown,
        K::Bool => Bool,
        _ if t.is_integer() || name == "char8_t" => Integral,
        K::Float | K::Double | K::LongDouble | K::Float16 | K::Float128 | K::Half => Floating,
        K::Enum => Enum,
        K::Pointer => Pointer,
        K::Record => Class,
        _ if name == "char8_t" => Integral,
        _ => Unknown,
    };
    let spelling = if t.is_const_qualified() {
        name.trim_start_matches("const ").trim_end_matches(" const")
    } else {
        &name
    };
    Some(ConcreteArg {
        spelling: type_name(spelling),
        class,
    })
}

type Bindings<'a> = FxHashMap<(&'a str, usize), FxHashSet<&'a ConcreteArg>>;

/// `seen` with the arguments of `facts` too.
pub fn merged<'a>(mut seen: Observed<'a>, facts: impl Iterator<Item = &'a Facts>) -> Observed<'a> {
    for (usr, i, arg) in facts.flat_map(|f| &f.0) {
        seen.0.entry((usr, *i)).or_default().insert(arg);
    }
    seen
}

#[derive(Clone, Default)]
pub struct Observed<'a>(Bindings<'a>);

impl Observed<'_> {
    pub fn excludes(&self, constraint: &PendingConstraint) -> bool {
        self.0
            .get(&(constraint.class_usr.as_str(), constraint.param_index))
            .is_some_and(|args| {
                args.iter()
                    .all(|arg| constraint.pred.eval(arg) == Some(false))
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingConstraint {
    class_usr: String,
    param_index: usize,
    pred: Pred,
}

fn type_params(e: Entity<'_>) -> impl Iterator<Item = (usize, String)> {
    e.get_children()
        .into_iter()
        .filter(|c| {
            matches!(
                c.get_kind(),
                E::TemplateTypeParameter
                    | E::NonTypeTemplateParameter
                    | E::TemplateTemplateParameter
            )
        })
        .enumerate()
        .filter(|(_, p)| p.get_kind() == E::TemplateTypeParameter)
        .filter_map(|(i, p)| Some((i, p.get_name()?)))
}

pub fn constraints<'tu>(
    around: Entity<'tu>,
    call: Entity<'tu>,
    candidate: Entity<'tu>,
) -> Vec<PendingConstraint> {
    let Some((class, usr)) = around.get_semantic_parent().and_then(|p| {
        (p.get_kind() == E::ClassTemplate && candidate.get_kind() == E::FunctionTemplate)
            .then_some((p, p.get_usr()?))
    }) else {
        return Vec::new();
    };
    let mut children = call.get_children().into_iter();
    if children.next().is_some_and(|e| tokens(e).contains('<')) {
        // Explicit arguments can supply a different U than deduction would.
        return Vec::new();
    }
    let args = call
        .get_arguments()
        .unwrap_or_else(|| children.filter(Entity::is_expression).collect());
    let params = candidate
        .get_children()
        .into_iter()
        .filter(|c| c.get_kind() == E::ParmDecl);
    let cls_params: HashMap<_, _> = type_params(class).map(|(i, n)| (n, i)).collect();
    let fn_params: HashSet<_> = type_params(candidate).map(|(_, n)| n).collect();
    args.into_iter()
        .zip(params)
        .filter_map(|(arg, parm)| {
            let name = deduced_name(parm.get_type()?)?;
            if !fn_params.contains(&name) {
                return None;
            }
            let bound = arg_type_param(arg)?;
            let &param_index = cls_params.get(&bound)?;
            let pred = enable_pred(candidate, &name)?;
            Some(PendingConstraint {
                class_usr: usr.0.clone(),
                param_index,
                pred,
            })
        })
        .collect()
}

// Only a plain value or const lvalue reference gives the unqualified bound type.
fn deduced_name(mut t: Type<'_>) -> Option<String> {
    if t.get_kind() == K::LValueReference {
        t = t.get_pointee_type().filter(Type::is_const_qualified)?;
    }
    if matches!(t.get_kind(), K::Unexposed | K::Dependent) {
        return peel_type_param_name(t);
    }
    None
}

fn arg_type_param(e: Entity<'_>) -> Option<String> {
    if let Some(name) = e.get_type().and_then(deduced_name) {
        return Some(name);
    }
    if e.get_kind() != E::MemberRefExpr {
        return None;
    }
    let base = member_base(&e)?.get_type()?;
    let name = member_name(&e)?;
    let class = class_of(base)?;
    let class = class.get_definition().unwrap_or(class);
    let field = class
        .get_children()
        .into_iter()
        .find(|c| c.get_kind() == E::FieldDecl && c.get_name().as_deref() == Some(&name))?;
    let field_param = deduced_name(field.get_type()?)?;
    let (index, _) = type_params(class).find(|(_, n)| *n == field_param)?;
    let base = base.get_pointee_type().unwrap_or(base);
    let args = base
        .get_template_argument_types()
        .or_else(|| base.get_canonical_type().get_template_argument_types())?;
    deduced_name((*args.get(index)?)?)
}

fn tokens(e: Entity<'_>) -> String {
    e.get_range().map_or_else(String::new, |r| {
        r.tokenize().iter().map(|t| t.get_spelling()).collect()
    })
}

/// What the candidate's declaration requires of `param`: its `std::enable_if` condition, its
/// `requires` clauses (before and after the declarator) and the concept constraining `param` in
/// the template parameter list (`template <std::integral U>`), all of them together.
fn enable_pred(candidate: Entity<'_>, param: &str) -> Option<Pred> {
    // Stop at the body. A function may carry enable_if in its return type or in a parameter.
    let extent = candidate.get_range()?;
    let children = candidate.get_children();
    // A named type parameter can be deduced without using its default.
    let bypassed = children.iter().any(|p| {
        p.get_kind() == E::TemplateTypeParameter
            && p.get_name().is_some_and(|n| !n.is_empty())
            && tokens(*p).contains("std::enable_if")
    });
    let end = children
        .into_iter()
        .find(Entity::is_statement)
        .and_then(|c| c.get_range())
        .map_or(extent.get_end(), |r| r.get_start());
    let words: Vec<String> = clang::source::SourceRange::new(extent.get_start(), end)
        .tokenize()
        .iter()
        .map(|t| t.get_spelling())
        .collect();
    let header = words.concat();
    let conditions: Vec<String> = (!bypassed)
        .then(|| enable_if_condition(&header))
        .flatten()
        .map(str::to_string)
        .into_iter()
        .chain(requires_clauses(&words))
        .chain(constrained(&words, param))
        .collect();
    if conditions.is_empty() {
        return None;
    }
    let mut types = HashMap::new();
    candidate.visit_children(|c, _| {
        if c.is_statement() {
            return EntityVisitResult::Continue;
        }
        if c.get_kind() == E::TypeRef
            && let Some(t) = c.get_type().filter(|t| concrete_arg(*t).is_some())
        {
            types.insert(
                tokens(c),
                type_name(&t.get_canonical_type().get_display_name()),
            );
        }
        EntityVisitResult::Recurse
    });
    (conditions.iter())
        .map(|c| Pred::parse(c, param, &types))
        .reduce(|a, b| Pred::And(Box::new(a), Box::new(b)))
}

fn enable_if_condition(header: &str) -> Option<&str> {
    let (_, tail) = header.split_once("std::enable_if")?;
    let (alias, tail) = tail.strip_prefix("_t").map_or((false, tail), |s| (true, s));
    let tail = tail.strip_prefix('<')?;
    let close = top_level(tail, ">")?;
    if !alias && !tail[close + 1..].starts_with("::type") {
        return None;
    }
    let condition = &tail[..close];
    Some(&condition[..top_level(condition, ",").unwrap_or(condition.len())])
}

/// The constraint of each `requires` clause in a declaration's words, joined without spaces. A
/// clause is primaries joined by `&&` and `||`; a requires expression (`requires { … }`) in one
/// becomes the opaque `requires_expression`.
fn requires_clauses(words: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < words.len() {
        i += 1;
        if words[i - 1] != "requires" {
            continue;
        }
        let mut clause = String::new();
        loop {
            i = primary(words, i, &mut clause);
            match words.get(i).map(String::as_str) {
                Some(op @ ("&&" | "||")) => {
                    clause.push_str(op);
                    i += 1;
                }
                _ => break,
            }
        }
        out.push(clause);
    }
    out
}

/// Appends the primary expression at `words[i]` to `out` and gives the index after it: a
/// parenthesized expression, a requires expression, or a name (`std::integral<T>`,
/// `std::is_integral<T>::value`).
fn primary(words: &[String], mut i: usize, out: &mut String) -> usize {
    match words.get(i).map(String::as_str) {
        Some("(") => {
            let end = balanced(words, i);
            out.push_str(&words[i..end].concat());
            return end;
        }
        Some("requires") => {
            for open in ["(", "{"] {
                if words.get(i + 1).is_some_and(|w| w == open) {
                    i = balanced(words, i + 1) - 1;
                }
            }
            out.push_str("requires_expression");
            return i + 1;
        }
        _ => {}
    }
    let mut name = true;
    while let Some(w) = words.get(i) {
        if w == "<" && !name {
            let end = balanced(words, i);
            out.push_str(&words[i..end].concat());
            i = end;
            continue;
        }
        if w == "::" {
            name = true;
        } else if name && w.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            name = false;
        } else {
            break;
        }
        out.push_str(w);
        i += 1;
    }
    i
}

/// The index after the bracket that closes `words[open]` (`(`, `{` or a template's `<`).
fn balanced(words: &[String], open: usize) -> usize {
    let angle = words[open] == "<";
    let (mut depth, mut nested) = (0, 0);
    for (i, w) in words.iter().enumerate().skip(open) {
        match w.as_str() {
            "(" | "{" | "[" => nested += 1,
            ")" | "}" | "]" => nested -= 1,
            "<" if angle && nested == 0 => depth += 1,
            ">" if angle && nested == 0 => depth -= 1,
            ">>" if angle && nested == 0 => depth -= 2,
            _ => {}
        }
        if nested <= 0 && depth <= 0 {
            return i + 1;
        }
    }
    words.len()
}

/// `C<param>` (`C<param, X>` for `C<X>`) when a template parameter list constrains `param`
/// with the concept `C`: `template <std::integral U>`, `template <std::same_as<int> U>`.
fn constrained(words: &[String], param: &str) -> Option<String> {
    let lists = (0..words.len())
        .filter(|&i| words[i] == "template" && words.get(i + 1).is_some_and(|w| w == "<"));
    lists.into_iter().find_map(|i| {
        let list = &words[i + 2..(balanced(words, i + 1) - 1).max(i + 2)];
        let mut params = Vec::new();
        let (mut start, mut j) = (0, 0);
        while j < list.len() {
            match list[j].as_str() {
                "," => {
                    params.push(&list[start..j]);
                    start = j + 1;
                    j += 1;
                }
                "<" | "(" | "{" => j = balanced(list, j),
                _ => j += 1,
            }
        }
        params.push(&list[start..]);
        params.into_iter().find_map(|p| {
            let p = &p[..p.iter().position(|w| w == "=").unwrap_or(p.len())];
            let (last, concept) = p.split_last()?;
            let first = concept.first()?;
            if last != param
                || matches!(first.as_str(), "typename" | "class")
                || concept.last()? == "..."
            {
                return None;
            }
            let concept = concept.concat();
            Some(match concept.split_once('<') {
                Some((name, args)) => format!("{name}<{param},{args}"),
                None => format!("{concept}<{param}>"),
            })
        })
    })
}

fn top_level(s: &str, needle: &str) -> Option<usize> {
    let (mut angle, mut paren) = (0, 0);
    for (i, ch) in s.char_indices() {
        if angle == 0 && paren == 0 && s[i..].starts_with(needle) {
            return Some(i);
        }
        match ch {
            '<' => angle += 1,
            '>' => angle -= 1,
            '(' => paren += 1,
            ')' => paren -= 1,
            _ => {}
        }
    }
    None
}

fn trait_arguments<'a>(name: &'a str, args: &'a str) -> (&'a str, Option<&'a str>) {
    // the standard concepts that are the traits below: std::integral<T> is
    // std::is_integral_v<T>, std::same_as<T, U> is std::is_same_v<T, U>
    let concept = match name {
        "integral" => Some("is_integral"),
        "floating_point" => Some("is_floating_point"),
        "same_as" => Some("is_same"),
        _ => None,
    };
    if let Some(name) = name.strip_suffix("_v") {
        (name, args.strip_suffix('>'))
    } else if let Some(name) = concept {
        (name, args.strip_suffix('>'))
    } else {
        (name, args.strip_suffix(">::value"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Pred {
    Constant(bool),
    Not(Box<Pred>),
    And(Box<Pred>, Box<Pred>),
    Or(Box<Pred>, Box<Pred>),
    Kind(ArgClass),
    Arithmetic,
    Fundamental,
    Same(String),
    Unknown,
}

impl Pred {
    fn parse(s: &str, param: &str, types: &HashMap<String, String>) -> Self {
        if ["?", ",", "="].iter().any(|op| top_level(s, op).is_some()) {
            return Self::Unknown;
        }
        for (op, join) in [("||", Self::Or as fn(_, _) -> _), ("&&", Self::And)] {
            if let Some(i) = top_level(s, op) {
                let left = Box::new(Self::parse(&s[..i], param, types));
                let right = Box::new(Self::parse(&s[i + 2..], param, types));
                return join(left, right);
            }
        }
        if let Some(inner) = s.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            return Self::parse(inner, param, types);
        }
        if let Some(inner) = s.strip_prefix('!') {
            return Self::Not(Box::new(Self::parse(inner, param, types)));
        }
        Self::atom(s, param, types)
    }

    fn atom(s: &str, param: &str, types: &HashMap<String, String>) -> Self {
        match s {
            "true" => return Self::Constant(true),
            "false" => return Self::Constant(false),
            _ => {}
        }
        let Some((name, args)) = s.strip_prefix("std::").and_then(|s| s.split_once('<')) else {
            return Self::Unknown;
        };
        let (name, args) = trait_arguments(name, args);
        if let ("is_same", Some(args)) = (name, args)
            && let Some(i) = top_level(args, ",")
        {
            let (a, b) = (&args[..i], &args[i + 1..]);
            return match (a == param, b == param) {
                (true, true) => Self::Constant(true),
                (true, false) => same(b, types),
                (false, true) => same(a, types),
                _ => Self::Unknown,
            };
        }
        if args != Some(param) {
            return Self::Unknown;
        }
        Self::trait_kind(name)
    }

    fn trait_kind(name: &str) -> Self {
        match name {
            "is_integral" => Self::Kind(ArgClass::Integral),
            "is_floating_point" => Self::Kind(ArgClass::Floating),
            "is_arithmetic" => Self::Arithmetic,
            "is_fundamental" => Self::Fundamental,
            "is_enum" => Self::Kind(ArgClass::Enum),
            "is_pointer" => Self::Kind(ArgClass::Pointer),
            _ => Self::Unknown,
        }
    }

    // None is Unknown. A known false conjunct or true disjunct decides the result.
    fn eval(&self, a: &ConcreteArg) -> Option<bool> {
        use ArgClass::*;
        let void_or_null =
            ["void", "std::nullptr_t", "decltype(nullptr)"].contains(&a.spelling.as_str());
        Some(match self {
            Self::Constant(b) => *b,
            Self::Not(p) => !p.eval(a)?,
            Self::And(l, r) | Self::Or(l, r) => {
                let decisive = matches!(self, Self::Or(_, _));
                let (l, r) = (l.eval(a), r.eval(a));
                return if [l, r].contains(&Some(decisive)) {
                    Some(decisive)
                } else {
                    Some(l? & r?)
                };
            }
            Self::Unknown => return None,
            Self::Fundamental if void_or_null => true,
            _ if a.class == Unknown => return None,
            Self::Same(other) => a.spelling == *other,
            Self::Arithmetic | Self::Fundamental => matches!(a.class, Integral | Bool | Floating),
            Self::Kind(k) => a.class == *k || (*k == Integral && a.class == Bool),
        })
    }
}

fn same(s: &str, types: &HashMap<String, String>) -> Pred {
    if let Some(t) = types.get(s) {
        return Pred::Same(t.clone());
    }
    let name = type_name(s);
    match name.as_str() {
        "std::string" | "bool" | "char" | "signedchar" | "unsignedchar" | "wchar_t" | "char8_t"
        | "char16_t" | "char32_t" | "short" | "unsignedshort" | "int" | "unsignedint" | "long"
        | "unsignedlong" | "longlong" | "unsignedlonglong" | "float" | "double" | "longdouble"
        | "void" => Pred::Same(name),
        _ => Pred::Unknown,
    }
}

fn type_name(s: &str) -> String {
    let s = s
        .replace("class ", "")
        .replace("struct ", "")
        .replace("enum ", "")
        .replace("std::__1::", "std::")
        .replace("std::__cxx11::", "std::");
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    match compact.as_str() {
        "std::basic_string<char>"
        | "std::basic_string<char,std::char_traits<char>,std::allocator<char>>" => {
            "std::string".into()
        }
        "signed" | "signedint" => "int".into(),
        "unsigned" => "unsignedint".into(),
        "shortint" | "signedshort" | "signedshortint" => "short".into(),
        "unsignedshortint" => "unsignedshort".into(),
        "longint" | "signedlong" | "signedlongint" => "long".into(),
        "unsignedlongint" => "unsignedlong".into(),
        "longlongint" | "signedlonglong" | "signedlonglongint" => "longlong".into(),
        "unsignedlonglongint" => "unsignedlonglong".into(),
        _ => compact,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(s: &str, spelling: &str, class: ArgClass) -> Option<bool> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        Pred::parse(&s, "U", &HashMap::new()).eval(&ConcreteArg {
            spelling: type_name(spelling),
            class,
        })
    }

    #[test]
    fn three_valued_traits_respect_precedence_and_grouping() {
        use ArgClass::*;
        let integral = "std::is_integral_v<U>";
        let pointer = "std::is_pointer<U>::value";
        assert_eq!(eval(integral, "bool", Bool), Some(true));
        assert_eq!(eval(pointer, "int *", Pointer), Some(true));
        assert_eq!(eval("std::is_enum_v<U>", "E", Enum), Some(true));
        assert_eq!(
            eval("std::is_floating_point_v<U>", "float", Floating),
            Some(true)
        );
        assert_eq!(eval("std::is_arithmetic_v<U>", "bool", Bool), Some(true));
        assert_eq!(
            eval("std::is_fundamental_v<U>", "void", Unknown),
            Some(true)
        );
        assert_eq!(
            eval("std::is_fundamental_v<U>", "int *", Pointer),
            Some(false)
        );
        assert_eq!(
            eval(
                &format!("{integral} || {pointer} && opaque<U>()"),
                "int",
                Integral
            ),
            Some(true)
        );
        assert_eq!(
            eval(&format!("!({integral} || opaque<U>())"), "T", Class),
            None
        );
        assert_eq!(
            eval(&format!("opaque<U>() && {integral}"), "T", Class),
            Some(false)
        );
        assert_eq!(
            eval(
                &format!("{integral} && opaque<U>() ? true : true"),
                "T",
                Class
            ),
            None
        );
    }

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn requires_clauses_and_constrained_parameters_become_conditions() {
        let header = words(
            "template < class U > requires std :: integral < U > && Custom < U > int f ( U ) const \
             requires ( ! std :: floating_point < U > ) || requires ( U u ) { u . size ( ) ; } \
             || std :: same_as < U , std :: vector < int >>",
        );
        assert_eq!(
            requires_clauses(&header),
            [
                "std::integral<U>&&Custom<U>",
                "(!std::floating_point<U>)||requires_expression||std::same_as<U,std::vector<int>>",
            ]
        );
        let list = words(
            "template < std :: same_as < int > U , std :: integral ... Vs , class W = int , \
             std :: floating_point X = double > void f ( U , W , X , Vs ... )",
        );
        assert_eq!(
            constrained(&list, "U").as_deref(),
            Some("std::same_as<U,int>")
        );
        assert_eq!(
            constrained(&list, "X").as_deref(),
            Some("std::floating_point<X>")
        );
        assert_eq!(constrained(&list, "Vs"), None);
        assert_eq!(constrained(&list, "W"), None);
    }

    #[test]
    fn standard_concepts_are_their_traits_and_the_rest_unknown() {
        use ArgClass::*;
        assert_eq!(eval("std::integral<U>", "bool", Bool), Some(true));
        assert_eq!(eval("std::integral<U>", "double", Floating), Some(false));
        assert_eq!(
            eval("(!std::floating_point<U>)", "double", Floating),
            Some(false)
        );
        assert_eq!(eval("std::same_as<U,int>", "int", Integral), Some(true));
        assert_eq!(eval("std::same_as<U,int>", "long", Integral), Some(false));
        assert_eq!(eval("std::same_as<U,const int>", "int", Integral), None);
        for unknown in [
            "std::signed_integral<U>",
            "std::unsigned_integral<U>",
            "Custom<U>",
            "requires_expression",
        ] {
            assert_eq!(eval(unknown, "MyKey", Class), None, "{unknown}");
        }
        assert_eq!(
            eval("std::is_enum_v<U>&&Custom<U>", "MyKey", Class),
            Some(false)
        );
    }

    #[test]
    fn canonical_names_match_the_standard_string_alias() {
        assert_eq!(
            eval(
                "std::is_same<U,std::string>::value",
                "class std::basic_string<char>",
                ArgClass::Class
            ),
            Some(true)
        );
        assert_eq!(
            eval(
                "std::is_same_v<std::string,U>",
                "std::__cxx11::basic_string<char, std::char_traits<char>, std::allocator<char>>",
                ArgClass::Class
            ),
            Some(true)
        );
        assert_eq!(
            eval(
                "std::is_same_v<std::string,U>",
                "struct Key",
                ArgClass::Class
            ),
            Some(false)
        );
    }
}
