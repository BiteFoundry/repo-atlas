use super::calls::overload_set;
use super::dependent::{dependent_field_type, is_const_object, members};
use super::templates::call_nargs;
use super::{class_of, member_base, member_name};
use crate::sfinae;
use clang::{Entity, EntityKind};
use std::collections::HashSet;

fn parameters<'tu>(f: &Entity<'tu>) -> Vec<Entity<'tu>> {
    f.get_arguments().unwrap_or_else(|| {
        f.get_children()
            .into_iter()
            .filter(|k| k.get_kind() == EntityKind::ParmDecl)
            .collect()
    })
}

fn parameter_pack(p: &Entity) -> bool {
    p.get_type()
        .is_some_and(|t| t.get_display_name().ends_with("..."))
}

/// Required and fixed parameters, plus a C vararg or template parameter pack.
fn arity(f: &Entity, params: &[Entity]) -> (usize, usize) {
    let mut min = 0;
    let mut max = 0;
    let mut variadic = f.is_variadic();
    for p in params {
        if parameter_pack(p) {
            variadic = true;
        } else {
            max += 1;
            let default = p.get_children().iter().any(|k| k.is_expression())
                && p.get_range()
                    .is_some_and(|r| r.tokenize().iter().any(|t| t.get_spelling() == "="));
            min += usize::from(!default);
        }
    }
    (min, if variadic { usize::MAX } else { max })
}

pub(super) fn takes(f: &Entity, n: usize) -> bool {
    let (min, max) = arity(f, &parameters(f));
    (min..=max).contains(&n)
}

pub(super) fn filter_overloads<'tu>(
    candidates: &mut Vec<Entity<'tu>>,
    call: &Entity<'tu>,
    callee: Option<&Entity<'tu>>,
) {
    let args = call.get_arguments().unwrap_or_else(|| {
        let skip = usize::from(callee.is_some_and(|k| k.is_expression()));
        call.get_children()
            .into_iter()
            .skip(skip)
            .filter(Entity::is_expression)
            .collect()
    });
    let fixed = args
        .iter()
        .filter(|arg| arg.get_kind() != EntityKind::PackExpansionExpr)
        .count();
    let callee_tokens = callee.map(sfinae::tokens).unwrap_or_default();
    let explicit = explicit_argument_count(&callee_tokens);
    let typed: Vec<_> = args.iter().map(argument_type).collect();
    let first_pack = args
        .iter()
        .position(|arg| arg.get_kind() == EntityKind::PackExpansionExpr);
    candidates.retain(|f| {
        let params = parameters(f);
        let (min, max) = arity(f, &params);
        let inputs = params
            .iter()
            .zip(&typed[..first_pack.unwrap_or(typed.len())])
            .take_while(|(param, _)| !parameter_pack(param));
        fixed <= max
            && (fixed < args.len() || fixed >= min)
            && inputs.clone().all(|(param, actual)| {
                actual.is_none_or(|actual| argument_can_bind(actual, param, f, explicit.is_some()))
            })
            && constraints_allow(f, inputs, explicit.unwrap_or(0))
    });
    if let [Some(actual)] = typed.as_slice() {
        // Prefer a viable one-argument overload for a class's own nested type over
        // an overload for an enclosing template parameter.
        let matches: HashSet<_> = candidates
            .iter()
            .filter_map(|f| {
                let [param]: [Entity<'_>; 1] = parameters(f).try_into().ok()?;
                let owner = f.get_semantic_parent()?;
                let expected = referent(param.get_type()?);
                nested_argument_matches(actual.ty, expected, owner).then_some(owner)
            })
            .collect();
        if !matches.is_empty() {
            candidates.retain(|f| {
                f.get_kind() != EntityKind::Method
                    || !f
                        .get_semantic_parent()
                        .is_some_and(|owner| matches.contains(&owner))
                    || !parameters(f)
                        .first()
                        .and_then(Entity::get_type)
                        .map(referent)
                        .is_some_and(|t| {
                            t.get_kind() == clang::TypeKind::Unexposed
                                && t.get_declaration().is_none()
                        })
            });
        }
    }
}

fn explicit_argument_count(words: &[String]) -> Option<usize> {
    let open = words.iter().position(|w| w == "<")?;
    let (end, args) = words[open + 1..].split_last()?;
    let countable = end == ">"
        && !args
            .iter()
            .any(|w| matches!(w.as_str(), "<" | ">" | ">>" | "..."));
    Some(if countable {
        usize::from(!args.is_empty()) + args.iter().filter(|w| w.as_str() == ",").count()
    } else {
        usize::MAX
    })
}

fn constraints_allow<'a, 'tu: 'a>(
    f: &Entity<'tu>,
    inputs: impl Iterator<Item = (&'a Entity<'tu>, &'a Option<ArgumentType<'tu>>)>,
    explicit: usize,
) -> bool {
    if f.get_kind() != EntityKind::FunctionTemplate {
        return true;
    }
    use EntityKind as E;
    use clang::TypeKind as K;
    let template_params: Vec<_> = f
        .get_children()
        .into_iter()
        .filter(|p| {
            matches!(
                p.get_kind(),
                E::TemplateTypeParameter
                    | E::NonTypeTemplateParameter
                    | E::TemplateTemplateParameter
            )
        })
        .collect();
    let deduced = &template_params[explicit.min(template_params.len())..];
    let bindings: Vec<_> = inputs
        .filter_map(|(p, actual)| {
            let ty = p.get_type()?.get_canonical_type();
            if ty.get_kind() == K::RValueReference {
                return None;
            }
            let expected = referent(ty);
            let tp = deduced.iter().find(|tp| {
                tp.get_kind() == E::TemplateTypeParameter
                    && tp
                        .get_type()
                        .is_some_and(|t| unqualified(t) == unqualified(expected))
            })?;
            let actual = actual.as_ref()?;
            let facts = sfinae::TypeFacts::from_type(
                actual.ty,
                actual.expr,
                ty.get_kind() == K::LValueReference && !expected.is_const_qualified(),
            );
            Some((*tp, facts))
        })
        .collect();
    template_params
        .iter()
        .filter_map(sfinae::enable_if)
        .all(|expr| {
            sfinae::evaluate(expr, &bindings, deduced, &detection_fails) != sfinae::Tribool::False
        })
}

fn detection_fails(primary: Entity) -> bool {
    use EntityKind as E;
    if primary.get_kind() != E::ClassTemplate
        || !primary.get_children().iter().any(|c| {
            c.get_kind() == E::BaseSpecifier
                && c.get_reference().is_some_and(|r| {
                    r.get_name().as_deref() == Some("false_type") && sfinae::std_decl(r)
                })
        })
    {
        return false;
    }
    let Some(scope) = primary.get_lexical_parent() else {
        return false;
    };
    let mut specializations = scope
        .get_children()
        .into_iter()
        .filter(|c| {
            matches!(
                c.get_kind(),
                E::ClassTemplatePartialSpecialization | E::StructDecl | E::ClassDecl
            ) && c
                .get_template()
                .is_some_and(|t| t.get_canonical_entity() == primary.get_canonical_entity())
        })
        .peekable();
    specializations.peek().is_some() && specializations.all(detected_call_fails)
}

fn detected_call_fails(specialization: Entity) -> bool {
    use EntityKind as E;
    let children = specialization.get_children();
    let [tp, trait_arg, ..] = children.as_slice() else {
        return false;
    };
    if tp.get_kind() != E::TemplateTypeParameter
        || trait_arg.get_reference() != Some(*tp)
        || !sfinae::tokens(&specialization)
            .windows(4)
            .any(|w| w == ["void_t", "<", "decltype", "("])
    {
        return false;
    }
    let Some(call) = children.iter().find(|c| c.get_kind() == E::CallExpr) else {
        return false;
    };
    let children = call.get_children();
    let [callee, declval] = children.as_slice() else {
        return false;
    };
    let declval_children = declval.get_children();
    let [declval_callee] = declval_children.as_slice() else {
        return false;
    };
    if declval.get_kind() != E::CallExpr
        || !standard_call(declval_callee, &["declval"])
        || !declval_callee
            .get_children()
            .iter()
            .any(|c| c.get_kind() == E::TypeRef && c.get_reference() == Some(*tp))
    {
        return false;
    }
    let overloads = referenced_overloads(callee);
    !overloads.is_empty() && overloads.iter().all(scalar_cannot_call)
}

fn scalar_cannot_call(f: &Entity) -> bool {
    use EntityKind as E;
    let params = parameters(f);
    let (min, max) = arity(f, &params);
    if !(min..=max).contains(&1) {
        return true;
    }
    let Some(expected) = params.first().and_then(Entity::get_type).map(referent) else {
        return false;
    };
    let expected = expected.get_canonical_type();
    if expected.get_kind() == clang::TypeKind::Pointer {
        return true;
    }
    let children = f.get_children();
    let template_types = children
        .iter()
        .filter(|c| c.get_kind() == E::TemplateTypeParameter)
        .filter_map(Entity::get_type);
    template_types.into_iter().any(|t| {
        let name = unqualified(t);
        if class_of(expected).is_some() && contains_type_parameter(expected, &name) {
            return true;
        }
        if unqualified(expected) != name {
            return false;
        }
        let member = format!("{name}::");
        f.get_type()
            .into_iter()
            .chain(
                children
                    .iter()
                    .filter(|c| c.get_kind() == E::NonTypeTemplateParameter)
                    .filter_map(Entity::get_type),
            )
            .any(|t| t.get_canonical_type().get_display_name().contains(&member))
    })
}

fn referenced_overloads<'tu>(callee: &Entity<'tu>) -> Vec<Entity<'tu>> {
    overload_set(callee).unwrap_or_else(|| callee.get_reference().into_iter().collect())
}

fn standard_call(callee: &Entity, names: &[&str]) -> bool {
    let overloads = referenced_overloads(callee);
    !overloads.is_empty()
        && overloads.into_iter().all(|d| {
            d.get_name().is_some_and(|n| names.contains(&n.as_str())) && sfinae::std_decl(d)
        })
}

fn referent(t: clang::Type<'_>) -> clang::Type<'_> {
    match t.get_kind() {
        clang::TypeKind::LValueReference | clang::TypeKind::RValueReference => {
            t.get_pointee_type().unwrap_or(t)
        }
        _ => t,
    }
}

#[derive(Clone, Copy)]
struct ArgumentType<'tu> {
    ty: clang::Type<'tu>,
    constant: bool,
    expr: Entity<'tu>,
}

/// Recovers a dependent auto initialized by a named value or a zero-argument member.
fn auto_initializer(e: Entity<'_>) -> Option<Entity<'_>> {
    e.get_reference()
        .filter(|d| d.get_kind() == EntityKind::VarDecl)?
        .get_children()
        .into_iter()
        .find(Entity::is_expression)
}

fn member_result(call: Entity<'_>) -> Option<(clang::Type<'_>, clang::Type<'_>)> {
    let callee = call.get_children().into_iter().next()?;
    if call.get_kind() != EntityKind::CallExpr
        || callee.get_kind() != EntityKind::MemberRefExpr
        || call_nargs(&call, Some(&callee)) != 0
    {
        return None;
    }
    let receiver = member_base(&callee)?.get_type()?;
    let class = class_of(receiver)?;
    let name = member_name(&callee)?;
    let mut overloads = members(class, &name, Some(0), 0);
    let constant = is_const_object(receiver);
    if constant || overloads.iter().any(|m| !m.is_const_method()) {
        overloads.retain(|m| m.is_const_method() == constant);
    }
    let [method] = overloads.as_slice() else {
        return None;
    };
    Some((method.get_result_type()?, referent(receiver)))
}

fn argument_type<'tu>(e: &Entity<'tu>) -> Option<ArgumentType<'tu>> {
    use clang::TypeKind as K;
    let mut ty = referent(e.get_type()?);
    if ty.get_kind() == K::Auto && ty.get_canonical_type().get_kind() == K::Auto {
        ty = auto_argument(*e)?;
    }
    if ty.get_kind() == K::Dependent
        && e.get_kind() == EntityKind::CallExpr
        && let [callee, operand] = e.get_children().as_slice()
        && standard_call(callee, &["move", "forward"])
    {
        return argument_type(operand);
    }
    let mut constant = ty.is_const_qualified();
    // libclang leaves *it dependent even when it is a const T* from a class template.
    if e.get_kind() == EntityKind::UnaryOperator
        && ty.get_kind() == K::Dependent
        && e.get_range()?.tokenize().first()?.get_spelling() == "*"
    {
        (ty, constant) = dereferenced_argument(*e)?;
    }
    Some(ArgumentType {
        ty,
        constant,
        expr: *e,
    })
}

fn auto_argument(e: Entity) -> Option<clang::Type> {
    let init = auto_initializer(e)?;
    let ty = init.get_type()?;
    if ty.get_kind() == clang::TypeKind::Dependent {
        Some(member_result(init)?.0)
    } else {
        Some(ty)
    }
}

fn dereferenced_argument(e: Entity) -> Option<(clang::Type, bool)> {
    let operand = *e.get_children().first()?;
    let init = auto_initializer(operand)?;
    let (result, receiver) = member_result(init)?;
    let pointee = result.get_canonical_type().get_pointee_type()?;
    let constant = pointee.is_const_qualified();
    let ty = class_of(receiver)
        .and_then(|class| {
            let name = unqualified(pointee);
            class_type_bindings(class, receiver)
                .find_map(|(param, arg)| (unqualified(param) == name).then_some(arg))
        })
        .unwrap_or(pointee);
    Some((ty, constant))
}

fn class_type_bindings<'tu>(
    class: Entity<'tu>,
    ty: clang::Type<'tu>,
) -> impl Iterator<Item = (clang::Type<'tu>, clang::Type<'tu>)> {
    class_template_arguments(class, ty).filter_map(|(p, t)| Some((p.get_type()?, t)))
}

pub(super) fn class_template_arguments<'tu>(
    class: Entity<'tu>,
    ty: clang::Type<'tu>,
) -> impl Iterator<Item = (Entity<'tu>, clang::Type<'tu>)> {
    class
        .get_children()
        .into_iter()
        .filter(|p| {
            matches!(
                p.get_kind(),
                EntityKind::TemplateTypeParameter
                    | EntityKind::NonTypeTemplateParameter
                    | EntityKind::TemplateTemplateParameter
            )
        })
        .zip(ty.get_template_argument_types().unwrap_or_default())
        .filter_map(|(param, arg)| Some((param, arg?)))
}

fn unqualified(ty: clang::Type) -> String {
    let name = ty.get_canonical_type().get_display_name();
    match name.strip_prefix("const ") {
        Some(name) => name.to_owned(),
        None => name,
    }
}

fn nested_argument_matches(actual: clang::Type, expected: clang::Type, owner: Entity) -> bool {
    let nested_here =
        |ty: clang::Type| ty.get_declaration().and_then(|d| d.get_semantic_parent()) == Some(owner);
    if !nested_here(actual) || !nested_here(expected) {
        return false;
    }
    let expected = unqualified(expected);
    if unqualified(actual) == expected {
        return true;
    }
    let actual = actual.get_canonical_type();
    class_of(actual).is_some_and(|class| {
        class.get_children().iter().any(|m| {
            (m.get_kind() == EntityKind::ConversionFunction
                || m.get_template_kind() == Some(EntityKind::ConversionFunction))
                && m.get_result_type().is_some_and(|t| {
                    let name = class_type_bindings(class, actual)
                        .fold(unqualified(t), |name, (param, arg)| {
                            name.replace(&unqualified(param), &unqualified(arg))
                        });
                    name == expected
                })
        })
    })
}

/// Infix and prefix syntax put the overloaded function after the first operand.
pub(super) fn operator_callee<'tu>(
    kids: &[Entity<'tu>],
    call: &Entity<'tu>,
) -> Option<Entity<'tu>> {
    let op = kids.iter().skip(1).copied().find(|k| {
        k.get_kind() == EntityKind::DeclRefExpr
            && k.get_reference().is_some_and(|r| {
                r.get_kind() == EntityKind::OverloadedDeclRef
                    && r.get_name().is_some_and(|n| n.starts_with("operator"))
            })
    })?;
    (!call.get_arguments()?.contains(&op)).then_some(op)
}

// Clang can leave a logical expression dependent even when both operands are
// pointers. This also occurs inside the double negation of an assert expansion.
pub(super) fn scalar_operand<'tu>(e: &Entity<'tu>, around: Option<&Entity<'tu>>) -> bool {
    let scalar = |t: clang::Type| {
        is_builtin_operand(t) && t.get_canonical_type().get_kind() != clang::TypeKind::Enum
    };
    let Some(ty) = e.get_type() else { return false };
    if ty.get_kind() != clang::TypeKind::Dependent {
        return scalar(ty);
    }
    let kids = e.get_children();
    let boolean_op = |op: &str| {
        matches!(
            op,
            "!" | "&&" | "||" | "==" | "!=" | "<" | ">" | "<=" | ">="
        )
    };
    match e.get_kind() {
        EntityKind::MemberRefExpr => dependent_field_type(*e, around).is_some_and(scalar),
        EntityKind::ParenExpr | EntityKind::UnexposedExpr => {
            kids.first().is_some_and(|k| scalar_operand(k, around))
        }
        EntityKind::BinaryOperator => {
            e.get_name()
                .or_else(|| crate::indirect::binop(e))
                .is_some_and(|op| boolean_op(&op))
                && kids.iter().all(|k| scalar_operand(k, around))
        }
        EntityKind::CallExpr => {
            if let Some(op) = operator_callee(&kids, e).and_then(|k| k.get_reference()?.get_name())
            {
                return op.strip_prefix("operator").is_some_and(boolean_op)
                    && e.get_arguments()
                        .is_some_and(|args| args.iter().all(|k| scalar_operand(k, around)));
            }
            member_result(*e).is_some_and(|(ty, _)| scalar(ty))
        }
        _ => false,
    }
}

fn argument_can_bind(
    actual: ArgumentType,
    param: &Entity,
    f: &Entity,
    explicit_template_args: bool,
) -> bool {
    use clang::TypeKind as K;
    let Some(param_type) = param.get_type() else {
        return true;
    };
    let expected = referent(param_type);
    if recursive_binding(actual.ty, expected) {
        return false;
    }
    if !scalar_parameter_accepts(actual, expected)
        || !lambda_parameters_match(actual.expr, expected)
    {
        return false;
    }
    let deduced = |ty: clang::Type| {
        let name = unqualified(ty);
        f.get_children().iter().any(|p| {
            p.get_kind() == EntityKind::TemplateTypeParameter
                && p.get_type().is_some_and(|t| unqualified(t) == name)
        })
    };
    // A scalar cannot deduce a template parameter from a class specialization.
    if !explicit_template_args
        && is_builtin_operand(actual.ty)
        && let Some(args) = expected.get_template_argument_types()
        && args.into_iter().flatten().any(deduced)
    {
        return false;
    }

    !(param_type.get_kind() == K::RValueReference
        && !expected.is_const_qualified()
        && actual.constant
        && unqualified(actual.ty) == unqualified(expected)
        && !deduced(expected))
}

fn scalar_parameter_accepts(actual: ArgumentType, expected: clang::Type) -> bool {
    use clang::TypeKind as K;
    let operand = actual.ty.get_canonical_type();
    let expected_kind = expected.get_canonical_type().get_kind();
    if expected_kind == K::Enum
        && (scalar_operand(&actual.expr, None)
            || (is_builtin_operand(operand)
                && operand.get_declaration() != expected.get_canonical_type().get_declaration()))
    {
        return false;
    }
    // A class without bases or conversion members cannot supply a pointer or enum.
    if matches!(expected_kind, K::Pointer | K::Enum)
        && operand.get_kind() == K::Record
        && let Some(class) = class_of(operand)
        && let Some(class) = class.get_template().or_else(|| class.get_definition())
    {
        let can_convert = class.get_children().into_iter().any(|m| {
            matches!(
                m.get_kind(),
                EntityKind::ConversionFunction | EntityKind::BaseSpecifier
            ) || (m.get_kind() == EntityKind::FunctionTemplate
                && m.get_template_kind() == Some(EntityKind::ConversionFunction))
        });
        if !can_convert {
            return false;
        }
    }

    true
}

fn lambda_parameters_match(expr: Entity, expected: clang::Type) -> bool {
    use clang::TypeKind as K;
    if expr.get_kind() == EntityKind::LambdaExpr
        && crate::indirect::std_class(expected).as_deref() == Some("function")
        && let Some(inputs) = expected
            .get_template_argument_types()
            .and_then(|a| a.into_iter().next()?)
            .and_then(|sig| sig.get_argument_types())
    {
        let points_to_const = |t: clang::Type| {
            t.get_pointee_type()
                .filter(|_| t.get_kind() == K::Pointer)
                .map(|p| p.is_const_qualified())
        };
        let params = expr.get_children();
        let lambda = params
            .iter()
            .filter(|p| p.get_kind() == EntityKind::ParmDecl);
        for (input, param) in inputs.into_iter().zip(lambda) {
            if points_to_const(input) == Some(true)
                && param.get_type().and_then(points_to_const) == Some(false)
            {
                return false;
            }
        }
    }

    true
}

fn contains_type_parameter(ty: clang::Type, parameter: &str) -> bool {
    let ty = ty.get_canonical_type();
    unqualified(ty) == parameter
        || ty
            .get_pointee_type()
            .is_some_and(|t| contains_type_parameter(t, parameter))
        || ty.get_template_argument_types().is_some_and(|args| {
            args.into_iter()
                .flatten()
                .any(|t| contains_type_parameter(t, parameter))
        })
}

fn recursive_binding(actual: clang::Type, expected: clang::Type) -> bool {
    use EntityKind as E;
    let parameter = unqualified(actual);
    let expected = expected.get_canonical_type();
    if !parameter
        .strip_prefix("type-parameter-")
        .is_some_and(|s| s.bytes().all(|c| c.is_ascii_digit() || c == b'-'))
        || !contains_type_parameter(expected, &parameter)
    {
        return false;
    }
    let Some(class) = expected
        .get_declaration()
        .filter(|c| c.get_kind() == E::ClassTemplate)
        .and_then(|c| c.get_definition())
    else {
        return false;
    };
    !class.get_children().into_iter().any(|ctor| {
        if (ctor.get_kind() != E::Constructor && ctor.get_template_kind() != Some(E::Constructor))
            || ctor.is_copy_constructor()
            || ctor.is_move_constructor()
            || !takes(&ctor, 1)
        {
            return false;
        }
        let Some(input) = parameters(&ctor)
            .first()
            .and_then(Entity::get_type)
            .map(referent)
        else {
            return false;
        };
        let name = unqualified(input);
        let accepts = class_type_bindings(class, expected)
            .any(|(p, a)| unqualified(p) == name && unqualified(a) == parameter)
            || ctor.get_children().iter().any(|c| {
                c.get_kind() == E::TemplateTypeParameter
                    && c.get_type().is_some_and(|t| unqualified(t) == name)
            });
        accepts
            && !ctor.get_children().iter().any(|p| {
                matches!(
                    p.get_kind(),
                    E::TemplateTypeParameter | E::NonTypeTemplateParameter
                ) && sfinae::enable_if(p).is_some()
            })
            && !sfinae::tokens(&ctor)
                .iter()
                .take_while(|w| w.as_str() != "{")
                .any(|w| w == "explicit" || w == "requires")
    })
}

/// An operand a builtin operator takes: a pointer, `nullptr`, an enum or an arithmetic type.
pub(super) fn is_builtin_operand(t: clang::Type) -> bool {
    use clang::TypeKind as K;
    matches!(
        t.get_canonical_type().get_kind(),
        K::Pointer
            | K::MemberPointer
            | K::Nullptr
            | K::Enum
            | K::Bool
            | K::CharS
            | K::CharU
            | K::SChar
            | K::UChar
            | K::WChar
            | K::Char16
            | K::Char32
            | K::Short
            | K::UShort
            | K::Int
            | K::UInt
            | K::Long
            | K::ULong
            | K::LongLong
            | K::ULongLong
            | K::Float
            | K::Double
            | K::LongDouble
    )
}

pub(super) fn is_builtin_type_word(w: &str) -> bool {
    matches!(
        w,
        "char"
            | "wchar_t"
            | "char8_t"
            | "char16_t"
            | "char32_t"
            | "bool"
            | "short"
            | "int"
            | "long"
            | "signed"
            | "unsigned"
            | "float"
            | "double"
    )
}
