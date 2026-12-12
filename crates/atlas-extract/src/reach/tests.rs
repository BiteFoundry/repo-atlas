use super::docs::out_of_line_mods;
use crate::syntax;

#[test]
fn out_of_line_mods_matches_rust_module_file_layout() {
    // Crate root: demos/custom.rs
    let root_src = r#"
mod util;
mod inner {
    pub mod child;
    #[path = "x.rs"]
    pub mod pathed;
}
#[path = "pdir"]
mod pmod {
    pub mod pchild;
}
#[path = "alt/aliased.rs"]
mod aliased;
#[cfg(unix)]
mod unix_only;
#[cfg(test)]
mod tests;
"#;
    let root_syntax = syntax::parse(root_src);
    let root_mods: Vec<_> = out_of_line_mods(
        "crates/pkg/demos/custom.rs",
        root_syntax.as_ref(),
        true,
        true,
    )
    .collect();
    type RootRow<'a> = (&'a str, Vec<(&'a str, bool)>, bool);
    let summary: Vec<RootRow<'_>> = root_mods
        .iter()
        .map(|m| {
            (
                m.name.as_str(),
                m.candidates.iter().map(|(p, d)| (p.as_str(), *d)).collect(),
                m.has_cfg,
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                "util",
                vec![
                    ("crates/pkg/demos/util.rs", false),
                    ("crates/pkg/demos/util/mod.rs", true),
                ],
                false,
            ),
            (
                "inner::child",
                vec![
                    ("crates/pkg/demos/inner/child.rs", false),
                    ("crates/pkg/demos/inner/child/mod.rs", true),
                ],
                false,
            ),
            (
                "inner::pathed",
                vec![("crates/pkg/demos/inner/x.rs", true)],
                false,
            ),
            (
                "pmod::pchild",
                vec![
                    ("crates/pkg/demos/pdir/pchild.rs", false),
                    ("crates/pkg/demos/pdir/pchild/mod.rs", true),
                ],
                false,
            ),
            (
                "aliased",
                vec![("crates/pkg/demos/alt/aliased.rs", true)],
                false,
            ),
            (
                "unix_only",
                vec![
                    ("crates/pkg/demos/unix_only.rs", false),
                    ("crates/pkg/demos/unix_only/mod.rs", true),
                ],
                true,
            ),
        ]
    );
}

#[test]
fn out_of_line_mods_in_submodules_and_aliased_files() {
    // Non-root plain module file: demos/sub.rs (own_dir_is_file_dir = false)
    let sub_src = r#"
mod leaf;
pub mod inner2 {
    pub mod nested;
    #[path = "z.rs"]
    pub mod pathed_nested;
}
#[path = "y.rs"]
pub mod top_pathed;
"#;
    let sub_syntax = syntax::parse(sub_src);
    let sub_mods: Vec<_> =
        out_of_line_mods("crates/pkg/demos/sub.rs", sub_syntax.as_ref(), false, true).collect();
    let sub_summary: Vec<(&str, Vec<(&str, bool)>)> = sub_mods
        .iter()
        .map(|m| {
            (
                m.name.as_str(),
                m.candidates.iter().map(|(p, d)| (p.as_str(), *d)).collect(),
            )
        })
        .collect();
    assert_eq!(
        sub_summary,
        vec![
            (
                "leaf",
                vec![
                    ("crates/pkg/demos/sub/leaf.rs", false),
                    ("crates/pkg/demos/sub/leaf/mod.rs", true),
                ],
            ),
            (
                "inner2::nested",
                vec![
                    ("crates/pkg/demos/sub/inner2/nested.rs", false),
                    ("crates/pkg/demos/sub/inner2/nested/mod.rs", true),
                ],
            ),
            (
                "inner2::pathed_nested",
                vec![("crates/pkg/demos/sub/inner2/z.rs", true)],
            ),
            ("top_pathed", vec![("crates/pkg/demos/y.rs", true)]),
        ]
    );

    // File loaded via #[path = "alt/aliased.rs"] (own_dir_is_file_dir = true)
    let aliased_syntax = syntax::parse("pub mod sib;");
    let aliased = out_of_line_mods(
        "crates/pkg/demos/alt/aliased.rs",
        aliased_syntax.as_ref(),
        true,
        true,
    )
    .next()
    .unwrap();
    assert_eq!(
        aliased.candidates,
        vec![
            ("crates/pkg/demos/alt/sib.rs".to_string(), false),
            ("crates/pkg/demos/alt/sib/mod.rs".to_string(), true),
        ]
    );
}
