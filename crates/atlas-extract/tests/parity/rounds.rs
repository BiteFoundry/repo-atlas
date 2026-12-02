use super::*;
use crate::index::{Document, Index, Ref};
use crate::workspace::Workspace;

/// Each line defines a function. Index references to those functions, leaving parameters
/// to the extractor's existing name-based local resolution for synthetic SCIP inputs.
fn compare(source: &str, check: impl FnOnce(&WorkspaceParamSummary<'_>)) {
    let lines: Vec<_> = source.lines().collect();
    let names: Vec<_> = lines
        .iter()
        .map(|line| line[3..].split('(').next().unwrap())
        .collect();
    let symbol = |name: &str| format!("rust-analyzer cargo demo 0.1.0 {name}().");
    let mut defs = Vec::new();
    let mut refs = Vec::new();
    let words = regex::Regex::new(r"\b[A-Za-z_]\w*\b").unwrap();
    for (i, (&line, &name)) in lines.iter().zip(&names).enumerate() {
        let pos = |col| Pos {
            line: i as u32,
            col,
        };
        let raw = symbol(name);
        defs.push(crate::Def {
            sym: Symbol::parse(&raw).unwrap(),
            symbol: raw.into(),
            doc: 0,
            at: pos(3),
            range: Range {
                start: pos(0),
                end: pos(line.len() as u32),
            },
            item: crate::source::Item {
                line: i as u32 + 1,
                code: line.into(),
                attrs: String::new(),
            },
            role: crate::Role::Graph,
            integration: false,
            cfg: crate::cfg::CfgExpr::True,
        });
        for word in words
            .find_iter(line)
            .filter(|m| m.start() > 3 && names.contains(&m.as_str()))
        {
            refs.push(Ref {
                symbol: symbol(word.as_str()).into(),
                at: pos(word.start() as u32),
            });
        }
    }
    let ix = Index {
        documents: vec![Document {
            path: "src/lib.rs".into(),
            defs: Vec::new(),
            refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        }],
        ..Default::default()
    };
    let texts = [Some(source.to_owned())];
    let by_symbol = crate::index_by_symbol(defs.iter().map(|d| &*d.symbol));
    let ids = names
        .iter()
        .map(|name| name.to_string())
        .collect::<Vec<_>>();
    let workspace = Workspace {
        packages: Vec::new(),
    };
    let ctx = Ctx::new(
        &ix,
        &workspace,
        &defs,
        &ids,
        &by_symbol,
        crate::parse_sources(&texts),
        &texts,
    );
    let syn = ctx.syntax[0].as_ref().unwrap();
    let binds = combinator_receiver_binds(&ctx, 0, syn);
    let facts = [document_facts(&ctx, 0, syn, &binds)];
    let found = adapters::find(&ctx, &crate::context::ChanOrigins::analyze(&ctx, &[false]));
    let impls = HashMap::new();
    let actual = analyze_workspace_params(&ctx, &[false], &impls, &found, &facts, &mut 0);
    let expected =
        analyze_workspace_params_full_scan(&ctx, &[false], &impls, &found, &facts, &mut 0);
    assert_eq!(actual, expected);
    check(&actual);
}

fn chain(hops: usize) -> String {
    let mut src = String::from("fn hop0(cb: fn()) { cb(); }\n");
    for n in 1..=hops {
        src.push_str(&format!("fn hop{n}(cb: fn()) {{ hop{}(cb); }}\n", n - 1));
    }
    src
}

#[test]
fn snapshot_propagation_stops_after_32_rounds() {
    for hops in [31, 32, 33] {
        compare(&chain(hops), |s| {
            for i in 0..=hops {
                assert_eq!(s.exec_params.contains_key(&i), i < 32, "hop {i} of {hops}");
            }
        });
    }
}

#[test]
fn cycles_and_removed_passthroughs() {
    compare(
        "fn a(cb: fn()) { b(cb); }\nfn b(cb: fn()) { a(cb); c(cb); }\nfn c(cb: fn()) -> fn() { cb(); cb }\nfn factory(cb: fn()) { let f = c(cb); f(); }",
        |s| {
            assert_eq!(s.exec_params.len(), 4);
            assert!(!s.passthrough_params.contains_key(&2));
            assert!(s.return_executed_fns.contains(&2));
        },
    );
}

#[test]
fn a_runner_reaches_only_later_bodies_in_the_last_round() {
    for hops in [29, 30] {
        let mut src = chain(hops);
        src.push_str("fn earlier(run: fn(fn()), job: fn()) { run(job); }\n");
        src.push_str(&format!(
            "fn supply(job: fn()) {{ earlier(hop{hops}, job); later(hop{hops}, job); }}\n"
        ));
        src.push_str("fn later(run: fn(fn()), job: fn()) { run(job); }\n");
        compare(&src, |s| {
            let consumes = |line| {
                s.local_exec_args
                    .iter()
                    .any(|&(_, pos, arg)| pos.line as usize == line && arg == 0)
            };
            assert_eq!(consumes(hops + 1), hops == 29);
            assert!(consumes(hops + 3));
        });
    }
}
