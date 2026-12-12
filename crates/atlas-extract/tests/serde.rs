//! fixtures/extract-serde: functions a `#[serde(...)]` attribute names are called by the code the
//! derive writes, so they count as called by a library (BUILD-GUIDE 2.1).
use pretty_assertions::assert_eq;

#[path = "serde/container.rs"]
mod container;
#[path = "serde/fields.rs"]
mod fields;
#[path = "serde/payload.rs"]
mod payload;
mod serde_input;

#[test]
fn functions_serde_attributes_name_are_marked_as_called_by_the_derive() {
    let (index, ws) = serde_input::load();
    let (atlas, report) = serde_input::build(&index, &ws);
    let marked: Vec<(String, &str)> = atlas
        .base
        .functions
        .iter()
        .filter_map(|f| Some((f.id.replace("serde_demo::", ""), f.lib_trait.as_deref()?)))
        .collect();
    // `skip_serializing_if`, `default = "…"`, both halves of `with = "stamp"`, a method by its
    // type (`Note::is_blank`) and a function of another module (`note::lenient`); std's
    // `Vec::is_empty` and `unused` are not marked
    assert_eq!(
        marked,
        [
            ("is_zero".to_string(), "serde::Serialize"),
            ("start".to_string(), "serde::Deserialize"),
            ("stamp::serialize".to_string(), "serde::Serialize"),
            ("stamp::deserialize".to_string(), "serde::Deserialize"),
            ("note::Note::is_blank".to_string(), "serde::Serialize"),
            ("note::lenient".to_string(), "serde::Deserialize"),
        ]
    );
    // no command reaches them, but they are not among the functions nothing calls
    assert_eq!(report.unreached.library, 6);
    assert_eq!(report.unreached.nowhere, 1);
}
