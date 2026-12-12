use super::*;

const LIB_SRC: &str = r#"pub mod inner {
    pub struct Guard(pub u32);
    impl Drop for Guard {
        fn drop(&mut self) {}
    }
    impl Guard {
        pub fn consume(self) -> u32 {
            self.0
        }
    }
    pub fn trimmed_free_owner() -> u32 {
        let g = Guard(1);
        g.0
    }
}

pub use inner::Guard;

pub type GuardAlias = inner::Guard;

pub fn take_param(g: Guard) -> u32 {
    g.0
}

pub fn take_alias_param(g: GuardAlias) -> u32 {
    g.0
}

pub fn early_return_multi(flag: bool) -> u32 {
    let g = Guard(2);
    if flag {
        return g.0;
    }
    g.0 + 1
}

pub fn return_only() -> Guard {
    Guard(3)
}

pub mod alpha {
    pub struct Token;
    impl Drop for Token {
        fn drop(&mut self) {}
    }
    pub fn own_alpha() {
        let _t = Token;
    }
}

pub mod beta {
    pub struct Token;
    impl Drop for Token {
        fn drop(&mut self) {}
    }
    pub fn own_beta() {
        let _t = Token;
    }
}

pub struct Ambiguous(pub u32);
impl Drop for Ambiguous {
    fn drop(&mut self) {}
}

pub fn own_outer_ambiguous() -> u32 {
    let a = Ambiguous(1);
    a.0
}

pub fn local_shadow_ambiguous() -> u32 {
    struct Ambiguous(u32);
    impl Drop for Ambiguous {
        fn drop(&mut self) {}
    }
    let inner = Ambiguous(2);
    inner.0
}

pub struct GenGuard<T>(pub T);
impl<T> Drop for GenGuard<T> {
    fn drop(&mut self) {}
}
pub fn own_generic_guard() {
    let _g = GenGuard(1u32);
}

pub trait Drop {
    fn drop(&mut self);
}
pub struct FakeDropTy;
impl Drop for FakeDropTy {
    fn drop(&mut self) {}
}
pub fn own_fake_drop() {
    let _f = FakeDropTy;
}
"#;

const BIN_SRC: &str = r#"fn main() {
    let _g = guard_lib::Guard(9);
}
"#;

const STD_DROP: &str = "rust-analyzer cargo core std ops/drop/Drop#";
const GUARD_TY: &str = "rust-analyzer cargo guard-lib 0.1.0 inner/Guard#";
const GUARD_DROP: &str = "rust-analyzer cargo guard-lib 0.1.0 inner/impl#[Guard][Drop]drop().";
const GUARD_CONSUME: &str = "rust-analyzer cargo guard-lib 0.1.0 inner/impl#[Guard]consume().";
const TRIMMED_FREE: &str = "rust-analyzer cargo guard-lib 0.1.0 inner/trimmed_free_owner().";
const ALIAS_TY: &str = "rust-analyzer cargo guard-lib 0.1.0 GuardAlias#";
const TAKE_PARAM: &str = "rust-analyzer cargo guard-lib 0.1.0 take_param().";
const TAKE_ALIAS_PARAM: &str = "rust-analyzer cargo guard-lib 0.1.0 take_alias_param().";
const EARLY_RET: &str = "rust-analyzer cargo guard-lib 0.1.0 early_return_multi().";
const RET_ONLY: &str = "rust-analyzer cargo guard-lib 0.1.0 return_only().";
const ALPHA_TOK: &str = "rust-analyzer cargo guard-lib 0.1.0 alpha/Token#";
const ALPHA_DROP: &str = "rust-analyzer cargo guard-lib 0.1.0 alpha/impl#[Token][Drop]drop().";
const OWN_ALPHA: &str = "rust-analyzer cargo guard-lib 0.1.0 alpha/own_alpha().";
const BETA_TOK: &str = "rust-analyzer cargo guard-lib 0.1.0 beta/Token#";
const BETA_DROP: &str = "rust-analyzer cargo guard-lib 0.1.0 beta/impl#[Token][Drop]drop().";
const OWN_BETA: &str = "rust-analyzer cargo guard-lib 0.1.0 beta/own_beta().";
const AMB_TY: &str = "rust-analyzer cargo guard-lib 0.1.0 Ambiguous#";
const AMB_DROP: &str = "rust-analyzer cargo guard-lib 0.1.0 impl#[Ambiguous][Drop]drop().";
const OWN_OUTER_AMB: &str = "rust-analyzer cargo guard-lib 0.1.0 own_outer_ambiguous().";
const LOCAL_SHADOW: &str = "rust-analyzer cargo guard-lib 0.1.0 local_shadow_ambiguous().";
const GEN_TY: &str = "rust-analyzer cargo guard-lib 0.1.0 GenGuard#";
const GEN_DROP: &str = "rust-analyzer cargo guard-lib 0.1.0 impl#[`GenGuard<T>`][Drop]drop().";
const OWN_GEN: &str = "rust-analyzer cargo guard-lib 0.1.0 own_generic_guard().";
const FAKE_TRAIT: &str = "rust-analyzer cargo guard-lib 0.1.0 Drop#";
const FAKE_TY: &str = "rust-analyzer cargo guard-lib 0.1.0 FakeDropTy#";
const FAKE_DROP: &str = "rust-analyzer cargo guard-lib 0.1.0 impl#[FakeDropTy][Drop]drop().";
const OWN_FAKE: &str = "rust-analyzer cargo guard-lib 0.1.0 own_fake_drop().";
const APP_MAIN: &str = "rust-analyzer cargo app 0.1.0 main().";

fn fixture_index() -> Index {
    let mut ix = Index::default();
    add_sym(&mut ix, STD_DROP, Kind::Trait);
    for s in [
        GUARD_TY, ALIAS_TY, ALPHA_TOK, BETA_TOK, AMB_TY, GEN_TY, FAKE_TY,
    ] {
        add_sym(&mut ix, s, Kind::Type);
    }
    add_sym(&mut ix, FAKE_TRAIT, Kind::Trait);
    for s in [
        GUARD_DROP,
        GUARD_CONSUME,
        TRIMMED_FREE,
        TAKE_PARAM,
        TAKE_ALIAS_PARAM,
        EARLY_RET,
        RET_ONLY,
        ALPHA_DROP,
        OWN_ALPHA,
        BETA_DROP,
        OWN_BETA,
        AMB_DROP,
        OWN_OUTER_AMB,
        LOCAL_SHADOW,
        GEN_DROP,
        OWN_GEN,
        FAKE_DROP,
        OWN_FAKE,
        APP_MAIN,
    ] {
        add_sym(&mut ix, s, Kind::Function);
    }

    let mut lib_defs = guard_defs();
    lib_defs.extend(shadow_and_generic_defs());
    let mut lib_refs = guard_refs();
    lib_refs.extend(drop_refs());
    let bin_defs = vec![ScipDef {
        symbol: Sym::from(APP_MAIN),
        at: pos_of(BIN_SRC, "main()"),
        range: item_range(BIN_SRC, "fn main()"),
    }];

    ix.documents = vec![
        make_doc("crates/app/src/main.rs", bin_defs, Vec::new()),
        make_doc("crates/guard-lib/src/lib.rs", lib_defs, lib_refs),
    ];

    ix
}

fn fn_range_at(src: &str, needle: &str, nth: usize) -> Range {
    let p = pos_of_nth(src, needle, nth);
    let line_start = src
        .lines()
        .take(p.line as usize)
        .map(|l| l.len() + 1)
        .sum::<usize>();
    let byte = line_start + p.col as usize;
    let bytes = src.as_bytes();
    let mut i = byte;
    let mut depth = 0i32;
    let mut seen = false;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            depth += 1;
            seen = true;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if seen && depth == 0 {
                i += 1;
                break;
            }
        }
        i += 1;
    }
    let end_line = src[..i].bytes().filter(|&b| b == b'\n').count() as u32;
    let end_ls = src[..i].rfind('\n').map_or(0, |k| k + 1);
    Range {
        start: p,
        end: Pos {
            line: end_line,
            col: (i - end_ls) as u32,
        },
    }
}

fn guard_defs() -> Vec<ScipDef> {
    vec![
        ScipDef {
            symbol: Sym::from(GUARD_TY),
            at: pos_of(LIB_SRC, "Guard(pub u32)"),
            range: item_range(LIB_SRC, "pub struct Guard(pub u32);"),
        },
        ScipDef {
            symbol: Sym::from(GUARD_DROP),
            at: pos_of_nth(LIB_SRC, "drop(&mut self)", 0),
            range: fn_range_at(LIB_SRC, "fn drop(&mut self)", 0),
        },
        ScipDef {
            symbol: Sym::from(GUARD_CONSUME),
            at: pos_of(LIB_SRC, "consume(self)"),
            range: item_range(LIB_SRC, "pub fn consume(self)"),
        },
        ScipDef {
            symbol: Sym::from(TRIMMED_FREE),
            at: pos_of(LIB_SRC, "trimmed_free_owner()"),
            range: item_range(LIB_SRC, "pub fn trimmed_free_owner()"),
        },
        ScipDef {
            symbol: Sym::from(ALIAS_TY),
            at: pos_of(LIB_SRC, "GuardAlias ="),
            range: item_range(LIB_SRC, "pub type GuardAlias = inner::Guard;"),
        },
        ScipDef {
            symbol: Sym::from(TAKE_PARAM),
            at: pos_of(LIB_SRC, "take_param("),
            range: item_range(LIB_SRC, "pub fn take_param("),
        },
        ScipDef {
            symbol: Sym::from(TAKE_ALIAS_PARAM),
            at: pos_of(LIB_SRC, "take_alias_param("),
            range: item_range(LIB_SRC, "pub fn take_alias_param("),
        },
        ScipDef {
            symbol: Sym::from(EARLY_RET),
            at: pos_of(LIB_SRC, "early_return_multi("),
            range: item_range(LIB_SRC, "pub fn early_return_multi("),
        },
        ScipDef {
            symbol: Sym::from(RET_ONLY),
            at: pos_of(LIB_SRC, "return_only("),
            range: item_range(LIB_SRC, "pub fn return_only("),
        },
        ScipDef {
            symbol: Sym::from(ALPHA_TOK),
            at: pos_of_nth(LIB_SRC, "Token;", 0),
            range: item_range(LIB_SRC, "pub struct Token;"),
        },
        ScipDef {
            symbol: Sym::from(ALPHA_DROP),
            at: pos_of_nth(LIB_SRC, "drop(&mut self)", 1),
            range: fn_range_at(LIB_SRC, "fn drop(&mut self)", 1),
        },
        ScipDef {
            symbol: Sym::from(OWN_ALPHA),
            at: pos_of(LIB_SRC, "own_alpha()"),
            range: item_range(LIB_SRC, "pub fn own_alpha()"),
        },
        ScipDef {
            symbol: Sym::from(BETA_TOK),
            at: Pos {
                line: pos_of_nth(LIB_SRC, "pub struct Token;", 1).line,
                col: pos_of_nth(LIB_SRC, "pub struct Token;", 1).col + "pub struct ".len() as u32,
            },
            range: Range {
                start: pos_of_nth(LIB_SRC, "pub struct Token;", 1),
                end: pos_of_nth(LIB_SRC, "pub struct Token;", 1),
            },
        },
        ScipDef {
            symbol: Sym::from(BETA_DROP),
            at: pos_of_nth(LIB_SRC, "drop(&mut self)", 2),
            range: fn_range_at(LIB_SRC, "fn drop(&mut self)", 2),
        },
        ScipDef {
            symbol: Sym::from(OWN_BETA),
            at: pos_of(LIB_SRC, "own_beta()"),
            range: item_range(LIB_SRC, "pub fn own_beta()"),
        },
    ]
}

fn shadow_and_generic_defs() -> Vec<ScipDef> {
    // Helper for local Ambiguous def/drop positions (second occurrence in file).
    let outer_amb_impl_drop_at = pos_of_nth(LIB_SRC, "fn drop(", 3);
    let local_amb_impl_drop_at = pos_of_nth(LIB_SRC, "fn drop(", 4);
    let gen_impl_drop_at = pos_of_nth(LIB_SRC, "fn drop(", 5);
    let fake_impl_drop_at = pos_of_nth(LIB_SRC, "fn drop(", 7);

    vec![
        ScipDef {
            symbol: Sym::from(AMB_TY),
            at: pos_of(LIB_SRC, "Ambiguous(pub u32)"),
            range: item_range(LIB_SRC, "pub struct Ambiguous(pub u32);"),
        },
        ScipDef {
            symbol: Sym::from(AMB_DROP),
            at: Pos {
                line: outer_amb_impl_drop_at.line,
                col: outer_amb_impl_drop_at.col + 3,
            },
            range: fn_range_at(LIB_SRC, "fn drop(", 3),
        },
        ScipDef {
            symbol: Sym::from(OWN_OUTER_AMB),
            at: pos_of(LIB_SRC, "own_outer_ambiguous()"),
            range: item_range(LIB_SRC, "pub fn own_outer_ambiguous()"),
        },
        ScipDef {
            symbol: Sym::from(LOCAL_SHADOW),
            at: pos_of(LIB_SRC, "local_shadow_ambiguous()"),
            range: item_range(LIB_SRC, "pub fn local_shadow_ambiguous()"),
        },
        // Function-local `struct Ambiguous` and `impl Drop for Ambiguous` with IDENTICAL SCIP symbols!
        ScipDef {
            symbol: Sym::from(AMB_TY),
            at: pos_of(LIB_SRC, "Ambiguous(u32)"),
            range: item_range(LIB_SRC, "struct Ambiguous(u32);"),
        },
        ScipDef {
            symbol: Sym::from(AMB_DROP),
            at: Pos {
                line: local_amb_impl_drop_at.line,
                col: local_amb_impl_drop_at.col + 3,
            },
            range: fn_range_at(LIB_SRC, "fn drop(", 4),
        },
        ScipDef {
            symbol: Sym::from(GEN_TY),
            at: pos_of(LIB_SRC, "GenGuard<T>(pub T)"),
            range: item_range(LIB_SRC, "pub struct GenGuard<T>(pub T);"),
        },
        ScipDef {
            symbol: Sym::from(GEN_DROP),
            at: Pos {
                line: gen_impl_drop_at.line,
                col: gen_impl_drop_at.col + 3,
            },
            range: fn_range_at(LIB_SRC, "fn drop(", 5),
        },
        ScipDef {
            symbol: Sym::from(OWN_GEN),
            at: pos_of(LIB_SRC, "own_generic_guard()"),
            range: item_range(LIB_SRC, "pub fn own_generic_guard()"),
        },
        ScipDef {
            symbol: Sym::from(FAKE_TY),
            at: pos_of(LIB_SRC, "FakeDropTy;"),
            range: item_range(LIB_SRC, "pub struct FakeDropTy;"),
        },
        ScipDef {
            symbol: Sym::from(FAKE_DROP),
            at: Pos {
                line: fake_impl_drop_at.line,
                col: fake_impl_drop_at.col + 3,
            },
            range: fn_range_at(LIB_SRC, "fn drop(", 7),
        },
        ScipDef {
            symbol: Sym::from(OWN_FAKE),
            at: pos_of(LIB_SRC, "own_fake_drop()"),
            range: item_range(LIB_SRC, "pub fn own_fake_drop()"),
        },
    ]
}

fn guard_refs() -> Vec<ScipRef> {
    // Add SCIP references for impl traits, impl self types, pub use re-export, alias RHS, and fn param types.
    let mut lib_refs = Vec::new();
    // `impl Drop for Guard`
    lib_refs.push(ScipRef {
        symbol: Sym::from(STD_DROP),
        at: pos_of(LIB_SRC, "Drop for Guard"),
    });
    lib_refs.push(ScipRef {
        symbol: Sym::from(GUARD_TY),
        at: pos_of(LIB_SRC, "Guard {\n        fn drop"),
    });
    // `impl Guard`
    lib_refs.push(ScipRef {
        symbol: Sym::from(GUARD_TY),
        at: pos_of(LIB_SRC, "Guard {\n        pub fn consume"),
    });
    // `pub use inner::Guard;`
    let reex_guard = pos_of(LIB_SRC, "inner::Guard;");
    lib_refs.push(ScipRef {
        symbol: Sym::from(GUARD_TY),
        at: Pos {
            line: reex_guard.line,
            col: reex_guard.col + "inner::".len() as u32,
        },
    });
    // `pub type GuardAlias = inner::Guard;`
    let alias_rhs = pos_of(LIB_SRC, "inner::Guard;\n\npub fn take_param");
    lib_refs.push(ScipRef {
        symbol: Sym::from(GUARD_TY),
        at: Pos {
            line: alias_rhs.line,
            col: alias_rhs.col + "inner::".len() as u32,
        },
    });
    // `fn take_param(g: Guard)`
    let tp_pos = pos_of(LIB_SRC, "g: Guard)");
    lib_refs.push(ScipRef {
        symbol: Sym::from(GUARD_TY),
        at: Pos {
            line: tp_pos.line,
            col: tp_pos.col + 3,
        },
    });
    // `fn take_alias_param(g: GuardAlias)`
    let tap_pos = pos_of(LIB_SRC, "g: GuardAlias)");
    lib_refs.push(ScipRef {
        symbol: Sym::from(ALIAS_TY),
        at: Pos {
            line: tap_pos.line,
            col: tap_pos.col + 3,
        },
    });
    lib_refs
}

fn drop_refs() -> Vec<ScipRef> {
    let mut lib_refs = Vec::new();
    // `alpha::Token` Drop
    lib_refs.push(ScipRef {
        symbol: Sym::from(STD_DROP),
        at: pos_of_nth(LIB_SRC, "Drop for Token", 0),
    });
    let at_tok = pos_of_nth(LIB_SRC, "for Token {", 0);
    lib_refs.push(ScipRef {
        symbol: Sym::from(ALPHA_TOK),
        at: Pos {
            line: at_tok.line,
            col: at_tok.col + 4,
        },
    });
    // `beta::Token` Drop
    lib_refs.push(ScipRef {
        symbol: Sym::from(STD_DROP),
        at: pos_of_nth(LIB_SRC, "Drop for Token", 1),
    });
    let bt_tok = pos_of_nth(LIB_SRC, "for Token {", 1);
    lib_refs.push(ScipRef {
        symbol: Sym::from(BETA_TOK),
        at: Pos {
            line: bt_tok.line,
            col: bt_tok.col + 4,
        },
    });
    // outer `impl Drop for Ambiguous`
    lib_refs.push(ScipRef {
        symbol: Sym::from(STD_DROP),
        at: pos_of_nth(LIB_SRC, "Drop for Ambiguous", 0),
    });
    let oa_pos = pos_of_nth(LIB_SRC, "for Ambiguous {", 0);
    lib_refs.push(ScipRef {
        symbol: Sym::from(AMB_TY),
        at: Pos {
            line: oa_pos.line,
            col: oa_pos.col + 4,
        },
    });
    // local `impl Drop for Ambiguous`
    lib_refs.push(ScipRef {
        symbol: Sym::from(STD_DROP),
        at: pos_of_nth(LIB_SRC, "Drop for Ambiguous", 1),
    });
    let la_pos = pos_of_nth(LIB_SRC, "for Ambiguous {", 1);
    lib_refs.push(ScipRef {
        symbol: Sym::from(AMB_TY),
        at: Pos {
            line: la_pos.line,
            col: la_pos.col + 4,
        },
    });
    // `impl<T> Drop for GenGuard<T>`
    lib_refs.push(ScipRef {
        symbol: Sym::from(STD_DROP),
        at: pos_of(LIB_SRC, "Drop for GenGuard<T>"),
    });
    let gg_pos = pos_of(LIB_SRC, "for GenGuard<T>");
    lib_refs.push(ScipRef {
        symbol: Sym::from(GEN_TY),
        at: Pos {
            line: gg_pos.line,
            col: gg_pos.col + 4,
        },
    });
    // workspace fake `impl Drop for FakeDropTy` -> ref points to workspace `FAKE_TRAIT`!
    lib_refs.push(ScipRef {
        symbol: Sym::from(FAKE_TRAIT),
        at: pos_of(LIB_SRC, "Drop for FakeDropTy"),
    });
    let fd_pos = pos_of(LIB_SRC, "for FakeDropTy");
    lib_refs.push(ScipRef {
        symbol: Sym::from(FAKE_TY),
        at: Pos {
            line: fd_pos.line,
            col: fd_pos.col + 4,
        },
    });

    lib_refs
}

fn fixture_workspace() -> Workspace {
    Workspace {
        packages: vec![
            Package {
                name: "app".into(),
                dir: "crates/app".into(),
                description: None,
                targets: vec![Target {
                    name: "app".into(),
                    kind: vec!["bin".into()],
                    src_path: "crates/app/src/main.rs".into(),
                    optional_feature: false,
                    required_features: Vec::new(),
                }],
                deps: Some(vec!["guard-lib".into()]),
                dev_deps: Some(Vec::new()),
                features: None,
                dep_edges: None,
            },
            Package {
                name: "guard-lib".into(),
                dir: "crates/guard-lib".into(),
                description: None,
                targets: vec![Target {
                    name: "guard_lib".into(),
                    kind: vec!["lib".into()],
                    src_path: "crates/guard-lib/src/lib.rs".into(),
                    optional_feature: false,
                    required_features: Vec::new(),
                }],
                deps: Some(Vec::new()),
                dev_deps: Some(Vec::new()),
                features: None,
                dep_edges: None,
            },
        ],
    }
}

const LIB_MIR: &str = r#"
fn inner::<impl at crates\guard-lib\src\lib.rs:{consume_impl_line}:5: {consume_impl_line}:15>::consume(_1: Guard) -> u32 {
    let mut _0: u32;
    bb0: {
        _0 = copy (_1.0: u32);
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}

fn trimmed_free_owner() -> u32 {
    let mut _0: u32;
    let _1: inner::Guard;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}

fn take_param(_1: Guard) -> u32 {
    let mut _0: u32;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}

fn take_alias_param(_1: Guard) -> u32 {
    let mut _0: u32;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}

fn early_return_multi(_1: bool) -> u32 {
    let mut _0: u32;
    let _2: inner::Guard;
    bb0: {
        switchInt(copy _1) -> [0: bb2, otherwise: bb1];
    }
    bb1: {
        drop(_2) -> [return: bb3, unwind: bb4];
    }
    bb2: {
        drop(_2) -> [return: bb3, unwind: bb4];
    }
    bb3: {
        return;
    }
    bb4 (cleanup): {
        drop(_2) -> [return: bb5, unwind terminate(cleanup)];
    }
    bb5 (cleanup): {
        resume;
    }
}

fn return_only() -> Guard {
    let mut _0: inner::Guard;
    bb0: {
        return;
    }
}

fn own_alpha() -> () {
    let mut _0: ();
    let _1: alpha::Token;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}

fn own_beta() -> () {
    let mut _0: ();
    let _1: beta::Token;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}

fn own_outer_ambiguous() -> u32 {
    let mut _0: u32;
    let _1: Ambiguous;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}

fn local_shadow_ambiguous() -> u32 {
    let mut _0: u32;
    let _1: local_shadow_ambiguous::Ambiguous;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}

fn own_generic_guard() -> () {
    let mut _0: ();
    let _1: GenGuard<u32>;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}

fn own_fake_drop() -> () {
    let mut _0: ();
    let _1: FakeDropTy;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}
"#;
fn fixture_units() -> Vec<MirUnit> {
    let consume_impl_line = pos_of(LIB_SRC, "impl Guard {").line + 1;
    let lib_mir = LIB_MIR.replace("{consume_impl_line}", &consume_impl_line.to_string());
    let bin_mir = r#"
fn main() -> () {
    let mut _0: ();
    let _1: guard_lib::Guard;
    bb0: {
        drop(_1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}
"#;

    vec![
        MirUnit {
            package: "guard-lib".into(),
            target_name: "guard_lib".into(),
            root_file: "crates/guard-lib/src/lib.rs".into(),
            text: lib_mir,
        },
        MirUnit {
            package: "app".into(),
            target_name: "app".into(),
            root_file: "crates/app/src/main.rs".into(),
            text: bin_mir.into(),
        },
    ]
}

fn assert_alias_edges(drop_edges: &[(&str, &str)]) {
    // Expected exact set of implicit Drop edges (10 pairs, no duplicates, no cross-links).
    let expected = [
        ("app::main", "guard_lib::inner::<Guard as Drop>::drop"),
        (
            "guard_lib::inner::Guard::consume",
            "guard_lib::inner::<Guard as Drop>::drop",
        ),
        (
            "guard_lib::inner::trimmed_free_owner",
            "guard_lib::inner::<Guard as Drop>::drop",
        ),
        (
            "guard_lib::take_param",
            "guard_lib::inner::<Guard as Drop>::drop",
        ),
        (
            "guard_lib::take_alias_param",
            "guard_lib::inner::<Guard as Drop>::drop",
        ),
        (
            "guard_lib::early_return_multi",
            "guard_lib::inner::<Guard as Drop>::drop",
        ),
        (
            "guard_lib::alpha::own_alpha",
            "guard_lib::alpha::<Token as Drop>::drop",
        ),
        (
            "guard_lib::beta::own_beta",
            "guard_lib::beta::<Token as Drop>::drop",
        ),
        (
            "guard_lib::own_outer_ambiguous",
            "guard_lib::<Ambiguous as Drop>::drop@crates/guard-lib/src/lib.rs",
        ),
        (
            "guard_lib::local_shadow_ambiguous",
            "guard_lib::<Ambiguous as Drop>::drop@crates/guard-lib/src/lib.rs#2",
        ),
        (
            "guard_lib::own_generic_guard",
            "guard_lib::<GenGuard<T> as Drop>::drop",
        ),
    ];

    assert_eq!(
        drop_edges.len(),
        expected.len(),
        "got edges: {drop_edges:#?}"
    );
    for pair in expected {
        assert!(
            drop_edges.contains(&pair),
            "missing expected edge {pair:?}; got: {drop_edges:#?}"
        );
    }
}

fn assert_no_false_positives(drop_edges: &[(&str, &str)]) {
    // Forbidden negatives & cross-links:
    assert!(
        !drop_edges
            .iter()
            .any(|(f, _)| *f == "guard_lib::return_only")
    );
    assert!(
        !drop_edges
            .iter()
            .any(|(f, _)| *f == "guard_lib::own_fake_drop")
    );
}

fn assert_no_shadow_cross_links(drop_edges: &[(&str, &str)]) {
    assert!(!drop_edges.contains(&(
        "guard_lib::own_outer_ambiguous",
        "guard_lib::<Ambiguous as Drop>::drop@crates/guard-lib/src/lib.rs#2"
    )));
    assert!(!drop_edges.contains(&(
        "guard_lib::local_shadow_ambiguous",
        "guard_lib::<Ambiguous as Drop>::drop@crates/guard-lib/src/lib.rs"
    )));
    assert!(!drop_edges.contains(&(
        "guard_lib::alpha::own_alpha",
        "guard_lib::beta::<Token as Drop>::drop"
    )));
}

#[test]
fn end_to_end_cross_crate_reexport_alias_params_shadowing_and_negatives() {
    let ix = fixture_index();
    let ws = fixture_workspace();
    let read = |p: &str| -> Option<String> {
        match p {
            "crates/guard-lib/src/lib.rs" => Some(LIB_SRC.to_string()),
            "crates/app/src/main.rs" => Some(BIN_SRC.to_string()),
            _ => None,
        }
    };
    let (repo, commit, config) = dummy_repo();
    let input = crate::Input {
        index: &ix,
        workspace: &ws,
        read: &read,
        repo,
        commit,
        config: &config,
    };
    let env = BuildEnv::direct(&config);

    // 1. Empty MIR matches existing `try_extract_with_conditions` identically.
    let (base_atlas, _) = crate::try_extract_with_conditions(&input, &env).expect("base");
    let (empty_mir_atlas, _) = crate::try_extract_with_mir(&input, &env, &[]).expect("empty mir");
    assert_eq!(base_atlas.base.edges, empty_mir_atlas.base.edges);

    // 2. With MIR units: check exact recovered implicit Drop pairs, edge attributes, dedup,
    //    and zero cross-links / false positives.
    let units = fixture_units();
    let (atlas, _report) = crate::try_extract_with_mir(&input, &env, &units).expect("with mir");

    let drop_edges: Vec<(&str, &str)> = atlas
        .base
        .edges
        .iter()
        .filter(|e| e.via.as_deref() == Some("implicit Drop"))
        .map(|e| {
            assert_eq!(e.kind, EdgeKind::Call);
            assert_eq!(e.conf, Some(Confidence::Inferred));
            assert_eq!(e.cond, None);
            (e.from.as_str(), e.to.as_str())
        })
        .collect();

    assert_alias_edges(&drop_edges);
    assert_no_false_positives(&drop_edges);
    assert_no_shadow_cross_links(&drop_edges);
    // Verify `libTrait` on Drop::drop functions is preserved.
    let guard_drop_fn = atlas
        .base
        .functions
        .iter()
        .find(|f| f.id == "guard_lib::inner::<Guard as Drop>::drop")
        .expect("guard drop fn");
    assert_eq!(
        guard_drop_fn.lib_trait.as_deref(),
        Some("core::ops::drop::Drop")
    );
}
