//! fixtures/extract-generic: dyn edges follow the type arguments the program gives, and `?`
//! reaches a workspace `From` impl (BUILD-GUIDE 2.1).
use pretty_assertions::assert_eq;

mod generic_input;

fn edges() -> Vec<String> {
    let (index, ws) = generic_input::load();
    let (atlas, _) = generic_input::build(&index, &ws);
    let name = |id: &str| id.trim_start_matches("gen_demo::").replace("shapes::", "");
    atlas
        .base
        .edges
        .iter()
        .map(|e| {
            let conf = if e.conf.is_some() { "?" } else { "" };
            format!(
                "{} -> {} {}{conf}",
                name(&e.from),
                name(&e.to),
                e.kind.as_str()
            )
        })
        .collect()
}

fn from(edges: &[String], f: &str) -> Vec<String> {
    let p = format!("{f} -> ");
    let mut v: Vec<String> = edges
        .iter()
        .filter(|e| e.starts_with(&p))
        .cloned()
        .collect();
    v.sort();
    v
}

#[test]
fn a_generic_call_reaches_the_types_its_callers_give() {
    let e = edges();
    // `S` is Square from main and Circle through `twice(&impl Shape)`
    assert_eq!(
        from(&e, "total"),
        [
            "total -> <Circle as Shape>::area dyn?",
            "total -> <Square as Shape>::area dyn?",
        ]
    );
    // the field's type comes from `Holder<Square>`
    assert_eq!(
        from(&e, "Holder<T>::run"),
        ["Holder<T>::run -> <Square as Shape>::area dyn?"]
    );
}

#[test]
fn a_trait_object_and_an_unknown_type_argument_keep_every_impl() {
    let e = edges();
    assert_eq!(from(&e, "dynamic").len(), 4, "{:?}", from(&e, "dynamic"));
    // nothing tells what `T` of `impl Shape for &T` is: every impl but itself
    assert_eq!(
        from(&e, "<&T as Shape>::area"),
        [
            "<&T as Shape>::area -> <Circle as Shape>::area dyn?",
            "<&T as Shape>::area -> <Square as Shape>::area dyn?",
            "<&T as Shape>::area -> <Unused as Shape>::area dyn?",
        ]
    );
}

#[test]
fn defaulted_trait_method_reaches_default_by_call_and_overrides_by_dyn() {
    let e = edges();
    // `&dyn Shape`: default impl (`call`) plus both overrides (`dyn?`); `Unused` has no override
    assert_eq!(
        from(&e, "dynamic_label"),
        [
            "dynamic_label -> <Circle as Shape>::label dyn?",
            "dynamic_label -> <Square as Shape>::label dyn?",
            "dynamic_label -> Shape::label call",
        ]
    );
    // generic `S` is only `Square`: default impl (`call`) plus Square's override (`dyn?`), not Circle
    assert_eq!(
        from(&e, "generic_label"),
        [
            "generic_label -> <Square as Shape>::label dyn?",
            "generic_label -> Shape::label call",
        ]
    );
    // generic `S` is only `Unused` (no override): only the default impl (`call`), no `dyn` edges
    assert_eq!(
        from(&e, "default_only_label"),
        ["default_only_label -> Shape::label call"]
    );
    // defaulted associated function (no `self`): narrowed to Square's override
    assert_eq!(
        from(&e, "scaled"),
        [
            "scaled -> <Square as Scale>::factor dyn?",
            "scaled -> Scale::factor call",
        ]
    );
    // inside `Shape::summary` (default impl), `self.label()` excludes `Square` (which overrides
    // `summary`) and keeps `Circle` (which only overrides `label`)
    assert_eq!(
        from(&e, "Shape::summary"),
        [
            "Shape::summary -> <Circle as Shape>::label dyn?",
            "Shape::summary -> Shape::label call",
        ]
    );
    // when the receiver is not `self` (`other.label()`), even an impl overriding `peer_label`
    // stays reachable as `other`
    assert_eq!(
        from(&e, "Shape::peer_label"),
        [
            "Shape::peer_label -> <Circle as Shape>::label dyn?",
            "Shape::peer_label -> <Square as Shape>::label dyn?",
            "Shape::peer_label -> Shape::label call",
        ]
    );
}

#[test]
fn question_mark_reaches_the_from_impl_of_the_two_error_types() {
    let e = edges();
    assert_eq!(
        from(&e, "load"),
        [
            "load -> <AppError as From<ParseError>>::from call?",
            "load -> parse call",
        ]
    );
    // the `?` is in a closure that returns Result<_, ParseError>: no conversion
    assert_eq!(from(&e, "load_later"), ["load_later -> parse call"]);
}

#[test]
fn a_method_of_a_trait_from_outside_the_workspace_names_the_trait() {
    let (index, ws) = generic_input::load();
    let (atlas, report) = generic_input::build(&index, &ws);
    let marked: Vec<(String, &str)> = atlas
        .base
        .functions
        .iter()
        .filter_map(|f| Some((f.id.replace("gen_demo::", ""), f.lib_trait.as_deref()?)))
        .collect();
    // `impl From<ParseError> for AppError` is std's trait; the `Shape` impls are the workspace's
    assert_eq!(
        marked,
        [(
            "<AppError as From<ParseError>>::from".to_string(),
            "core::convert::From"
        )]
    );
    assert_eq!(report.lib_trait_functions, 1);
    // `load` reaches it through `?`, so it is not among the unreached
    assert_eq!(report.unreached.library, 0);
}
