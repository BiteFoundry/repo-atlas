use super::*;

use crate::index::{Document, Index, Range};
use crate::workspace::{Package, Target, Workspace};

fn binary_workspace() -> (Index, Vec<Def>, Workspace, Vec<Option<String>>) {
    let mut ix = Index::default();
    let mut defs = Vec::new();
    let mut ws = Workspace {
        packages: Vec::new(),
    };
    let mut texts = Vec::new();
    for (pkg, name, kind, deps) in [
        ("small", "main", "bin", vec!["shared"]),
        ("full", "main", "bin", vec!["shared", "lock"]),
        ("shared", "visit", "lib", vec![]),
        ("lock", "custom", "lib", vec![]),
    ] {
        let path = format!("{pkg}/src/{kind}.rs");
        ws.packages.push(Package {
            name: pkg.into(),
            dir: pkg.into(),
            targets: vec![Target {
                name: pkg.into(),
                kind: vec![kind.into()],
                src_path: path.clone(),
                ..Default::default()
            }],
            deps: Some(deps.into_iter().map(String::from).collect()),
            ..Default::default()
        });
        let symbol = format!("rust-analyzer cargo {pkg} 0.1.0 {name}().");
        let text = format!("fn {name}() {{}}");
        let range = Range {
            start: Pos { line: 0, col: 0 },
            end: Pos {
                line: 0,
                col: text.len() as u32,
            },
        };
        defs.push(Def {
            sym: Symbol::parse(&symbol).unwrap(),
            symbol: symbol.into(),
            doc: ix.documents.len(),
            at: Pos { line: 0, col: 3 },
            range,
            item: crate::source::Item {
                line: 1,
                code: text.clone(),
                attrs: String::new(),
            },
            role: Role::Graph,
            integration: false,
            cfg: crate::cfg::CfgExpr::True,
        });
        ix.documents.push(Document {
            path,
            defs: vec![],
            refs: vec![],
            locals: vec![],
            local_occ: vec![],
            local_info: Default::default(),
        });
        texts.push(Some(text));
    }

    (ix, defs, ws, texts)
}

// Cargo test executables supply bin: edges. Inject the same edge kind between product mains.
#[test]
fn binary_spawn_resets_program_before_entering_the_child_main() {
    let (ix, defs, ws, texts) = binary_workspace();
    let ids: Vec<_> = defs.iter().map(|d| d.sym.path()).collect();
    let by_symbol = crate::index_by_symbol(defs.iter().map(|d| &*d.symbol));
    let ctx = Ctx::new(
        &ix,
        &ws,
        &defs,
        &ids,
        &by_symbol,
        crate::parse_sources(&texts),
        &texts,
    );
    let members = ws.packages.iter().map(|p| p.name.as_str()).collect();
    let skip = [false; 4];
    let input = crate::SiteInputs {
        ctx: &ctx,
        skip_doc: &skip,
        members: &members,
        resolved: None,
        target_cfg: None,
        commands: &[],
    };
    let origins = ChanOrigins::analyze(&ctx, &skip);
    let found = adapters::find(&ctx, &origins);
    let exec = crate::callable::ExecEvidence::analyze(
        &ctx,
        &members,
        &skip,
        &Default::default(),
        &found,
        &mut vec![],
    );
    let (solver, _) = Solver::solve(&input, &mut []);
    let mut edges: Vec<_> = [
        (0, 2, EdgeKind::Call, None),
        (0, 1, EdgeKind::Spawn, Some("bin:full")),
        (2, 1, EdgeKind::Spawn, Some("bin:full")),
        (1, 2, EdgeKind::Call, None),
        (2, 3, EdgeKind::Call, Some("mono")),
    ]
    .into_iter()
    .map(|(from, to, kind, via): (usize, usize, _, _)| Edge {
        from: ids[from].clone(),
        to: ids[to].clone(),
        kind,
        via: via.map(String::from),
        ctx: None,
        cond: None,
        conf: None,
        sites: None,
        candidates: None,
    })
    .collect();
    attach_edge_contexts(
        &ContextInput {
            ctx: &ctx,
            graph: &[0, 1, 2, 3],
            skip_doc: &skip,
            out: &[vec![], vec![], vec![], vec![]],
            exec: &exec,
            process_res: &Default::default(),
            solver: &solver,
            chan_origins: &origins,
            found: &found,
            dyn_sites: &[],
            test_targets: &[vec![], vec![], vec![], vec![]],
        },
        &mut edges,
        &mut Default::default(),
    );
    let edge = |u: usize, v: usize| {
        edges
            .iter()
            .find(|e| e.from == ids[u] && e.to == ids[v])
            .unwrap()
    };
    let parent = edge(0, 2).step_ctx(None)[0];
    assert!(parent.is_some());
    assert!(edge(2, 3).step_ctx(parent).is_empty());
    assert_eq!(edge(0, 1).step_ctx(None), [None]);
    assert_eq!(edge(2, 1).step_ctx(parent), [None]);
    let child = edge(1, 2).step_ctx(None)[0];
    assert!(!edge(2, 3).step_ctx(child).is_empty());
}
