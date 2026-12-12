//! Regression tests for D6: `#[derive(...)]` calls to `Default`, `Clone`, `Ord` and `Hash`
//! connect concrete fields to manual workspace trait impls through generated MIR and report
//! resolution counts separately from the
//! original SCIP `noDefinitionDerived` diagnosis without mixing `no symbol` calls.
use atlas_model::schema::{Confidence, EdgeKind};
use fixture::build;
use std::collections::HashSet;

#[path = "derive_call/aliases.rs"]
mod aliases;
#[path = "derive_call/fixture.rs"]
mod fixture;
#[path = "derive_call/wrappers.rs"]
mod wrappers;

#[test]
fn derived_calls_link_concrete_field_impls_and_report_unresolved_reasons() {
    let (atlas, report) = build();

    // Schema validation passes with zero errors.
    let val = atlas_model::validate(&serde_json::to_value(&atlas).expect("json"));
    assert!(val.ok(), "{:?}", val.errors);

    let find_edge = |from: &str, to: &str| {
        atlas
            .base
            .edges
            .iter()
            .find(|e| e.from == from && e.to == to)
    };

    // 1. Positive Default / Clone / Ord / Hash / nested derive / partial derive edges
    for (to, expected_via) in [
        ("app::<Inner as Default>::default", "derive(Default) Outer"),
        (
            "app::<PartialInner as Default>::default",
            "derive(Default) PartialOuter",
        ),
        (
            "app::<NestedLeaf as Default>::default",
            "derive(Default) NestedOuter",
        ),
        (
            "app::<ManualClone as Clone>::clone",
            "derive(Clone) CloneOuter",
        ),
        ("app::<ManualOrd as Ord>::cmp", "derive(Ord) OrdOuter"),
        ("app::<ManualHash as Hash>::hash", "derive(Hash) HashOuter"),
    ] {
        let e = find_edge("app::main", to).unwrap_or_else(|| panic!("missing edge to {to}"));
        assert_eq!(e.kind, EdgeKind::Call);
        assert_eq!(e.conf, Some(Confidence::Inferred));
        assert_eq!(e.via.as_deref(), Some(expected_via));
    }

    // 2. Negative Option<OptInner> and enum #[default] unit variant must NOT link OptInner::default
    assert!(
        find_edge("app::main", "app::<OptInner as Default>::default").is_none(),
        "Option<OptInner>::default() and #[default] unit variant must not link OptInner::default"
    );

    // 3. Command reachability: Inner::default + helper + other linked impls are reached;
    // OptInner::default stays unreached from bin:app (classified under library because Default is std).
    let history = atlas_model::History::new(&atlas);
    let view = atlas_engine::View::new(history.snapshot(0));
    let u = view.unreached();
    let unreached_all: HashSet<&str> = u
        .library
        .iter()
        .chain(&u.under_library)
        .chain(&u.nowhere)
        .copied()
        .collect();
    assert!(!unreached_all.contains("app::<Inner as Default>::default"));
    assert!(!unreached_all.contains("app::inner_default_helper"));
    assert!(!unreached_all.contains("app::<NestedLeaf as Default>::default"));
    assert!(!unreached_all.contains("app::<ManualClone as Clone>::clone"));
    assert!(!unreached_all.contains("app::<ManualOrd as Ord>::cmp"));
    assert!(!unreached_all.contains("app::<ManualHash as Hash>::hash"));
    assert!(unreached_all.contains("app::<OptInner as Default>::default"));

    // 4. Original SCIP diagnosis stays intact and separate from derivedCalls resolution;
    // `mystery_from` stays in `no_symbol` and never enters `no_definition_derived` or `derived_calls`.
    assert_eq!(report.call_sites.no_symbol, 1);
    assert_eq!(report.call_sites.no_definition, 12);
    assert_eq!(report.call_sites.no_definition_derived, 12);

    let dc = &report.derived_calls;
    assert_eq!(dc.total, 12);
    assert_eq!(dc.total, report.call_sites.no_definition_derived);
    assert_eq!(dc.resolved + dc.partial + dc.unresolved, dc.total);
    assert_eq!(dc.resolved, 12);
    assert_eq!(dc.partial, 0);
    assert_eq!(dc.unresolved, 0);
    assert_eq!(dc.linked, 6);
    assert!(dc.unresolved_reasons.is_empty());
    assert!(dc.unresolved_sites.is_empty());

    // Raw vs derived breakdown separates raw SCIP no_definition from post-resolution derived calls.
    let br = &report.unresolved_call_breakdown;
    assert_eq!(br.raw_no_definition, 12);
    assert_eq!(br.raw_no_definition_derived, 12);
    assert_eq!(br.raw_no_definition_other, 0);
    assert_eq!(br.derived_resolved, 12);
    assert_eq!(br.derived_remaining, 0);
    assert_eq!(br.no_symbol, 1);
    assert_eq!(br.no_symbol_inactive_cfg, 0);
    assert_eq!(br.no_symbol_other, 1);
    assert_eq!(br.remaining_after_derived, 1);
    assert!(
        dc.unresolved_sites
            .iter()
            .all(|s| !s.contains("mystery_from")),
        "no_symbol call must not appear in derivedCalls.unresolvedSites: {:?}",
        dc.unresolved_sites
    );

    // 5. Inferred edge count matches base.edges
    let inferred_count = atlas
        .base
        .edges
        .iter()
        .filter(|e| e.conf == Some(Confidence::Inferred))
        .count();
    assert_eq!(report.inferred_edges, inferred_count);
}
