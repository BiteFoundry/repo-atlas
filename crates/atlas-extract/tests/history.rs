//! Deltas between extracted snapshots replay to the same snapshots.
use atlas_extract::history::{Step, assemble, delta, extend, last_snapshot, numstat};
use atlas_model::schema::{Atlas, BaseCommit, Command, Edge, EdgeKind, FileChange, Function, Test};
use atlas_model::{History, validate};
use pretty_assertions::assert_eq;
use std::collections::BTreeSet;

mod mini_input;

fn base() -> Atlas {
    let (index, ws) = mini_input::load();
    mini_input::build(&index, &ws).0
}

fn commit(sha: &str) -> BaseCommit {
    BaseCommit {
        sha: sha.into(),
        title: Some(format!("commit {sha}")),
        pr: None,
        merged_at: None,
    }
}

/// The mini data after a commit that removes, changes and adds things.
fn changed(a: &Atlas) -> Atlas {
    let mut b = a.clone();
    let gone = "shop_core::parse_line";
    b.base.functions.retain(|f| f.id != gone);
    b.base.edges.retain(|e| e.from != gone && e.to != gone);
    let v = b
        .base
        .functions
        .iter_mut()
        .find(|f| f.id == "shop_core::validate")
        .expect("validate");
    v.code = v.code.replace("empty name", "name is empty");
    v.hash = atlas_model::hash::body_hash(&v.code);
    let mut d = v.clone();
    d.id = "shop_core::discount".into();
    d.name = "discount".into();
    d.code = "pub fn discount(c: u64) -> u64 {\n    c / 2\n}".into();
    d.hash = atlas_model::hash::body_hash(&d.code);
    b.base.functions.push(d);
    b.base.edges.push(Edge {
        from: "shop_cli::price".into(),
        to: "shop_core::discount".into(),
        kind: EdgeKind::Call,
        cond: None,
        via: None,
        conf: None,
        ctx: None,
        sites: None,
        candidates: None,
    });
    let e = b
        .base
        .edges
        .iter_mut()
        .find(|e| e.to == "shop_api::notify_big_item")
        .expect("edge");
    e.cond = Some("[item.cents > 2_000_000]".into());
    b.base.commands.retain(|c| c.id != "GET /health");
    b.base.commands.push(Command {
        id: "shop discount".into(),
        group: "CLI".into(),
        verb: "CLI".into(),
        label: "shop discount".into(),
        root: "shop_core::discount".into(),
        desc: None,
        reg: None,
    });
    b.tests.get_or_insert_default().push(Test {
        id: None,
        name: "tests::discount_halves".into(),
        krate: Some("shop-core".into()),
        kind: Some("단위".into()),
        framework: None,
        entry: Some(vec!["shop_core::discount".into()]),
        deps: None,
        entry_ctx: None,
        unresolved: None,
        input_files: None,
        since: None,
    });
    b
}

/// Only a line number moves.
fn moved(b: &Atlas) -> Atlas {
    let mut c = b.clone();
    c.base
        .functions
        .iter_mut()
        .find(|f| f.id == "shop_core::price_with_tax")
        .expect("price")
        .line += 3;
    c
}

fn view(
    fns: Vec<&Function>,
    edges: Vec<&Edge>,
    cmds: Vec<&Command>,
) -> (Vec<String>, BTreeSet<String>, BTreeSet<String>) {
    let mut f: Vec<String> = fns
        .iter()
        .map(|f| serde_json::to_string(f).expect("json"))
        .collect();
    f.sort();
    let e = edges
        .iter()
        .map(|e| serde_json::to_string(e).expect("json"))
        .collect();
    let c = cmds
        .iter()
        .map(|c| serde_json::to_string(c).expect("json"))
        .collect();
    (f, e, c)
}

#[test]
fn replaying_the_deltas_gives_each_snapshot_back() {
    let a = base();
    let b = changed(&a);
    let c = moved(&b);
    let files = vec![FileChange {
        path: "crates/shop-core/src/lib.rs".into(),
        add: 3,
        del: 1,
    }];
    let steps = vec![
        Step {
            commit: commit("b000001"),
            files: files.clone(),
            atlas: b.clone(),
        },
        Step {
            commit: commit("c000002"),
            files,
            atlas: c.clone(),
        },
    ];
    let all = assemble(a.clone(), steps);
    let report = validate(&serde_json::to_value(&all).expect("json"));
    assert!(report.ok(), "{:?}", report.errors);

    let h = History::new(&all);
    for (i, want) in [&a, &b, &c].into_iter().enumerate() {
        let s = h.snapshot(i);
        let got = view(
            s.functions.values().copied().collect(),
            s.edges.values().flatten().copied().collect(),
            s.commands.clone(),
        );
        let exp = view(
            want.base.functions.iter().collect(),
            want.base.edges.iter().collect(),
            want.base.commands.iter().collect(),
        );
        assert_eq!(got, exp, "snapshot {i}");
    }

    let d = all.commits.as_ref().expect("commits");
    let fx = d[0]
        .delta
        .as_ref()
        .and_then(|x| x.functions.as_ref())
        .expect("functions");
    let ids =
        |v: &Option<Vec<Function>>| v.iter().flatten().map(|f| f.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&fx.added), ["shop_core::discount"]);
    assert_eq!(ids(&fx.modified), ["shop_core::validate"]);
    assert_eq!(
        fx.removed.as_deref(),
        Some(&["shop_core::parse_line".to_string()][..])
    );
    // the edge into the removed function goes with it, not in edges.removed
    let ex = d[0]
        .delta
        .as_ref()
        .and_then(|x| x.edges.as_ref())
        .expect("edges");
    let removed: Vec<String> = ex
        .removed
        .iter()
        .flatten()
        .map(|r| format!("{}>{}", r.from, r.to))
        .collect();
    assert_eq!(removed, ["shop_api::add_item>shop_api::notify_big_item"]);
    // a moved function is a modified record with the same hash
    let moved_fx = d[1]
        .delta
        .as_ref()
        .and_then(|x| x.functions.as_ref())
        .expect("functions");
    assert_eq!(ids(&moved_fx.modified), ["shop_core::price_with_tax"]);
    // the new test is "added" by the commit that brought it
    let since: Vec<(String, Option<String>)> = all
        .tests
        .iter()
        .flatten()
        .map(|t| (t.name.clone(), t.since.clone()))
        .collect();
    assert_eq!(
        since.last(),
        Some(&(
            "tests::discount_halves".to_string(),
            Some("b000001".to_string())
        ))
    );
    assert!(since[..since.len() - 1].iter().all(|(_, s)| s.is_none()));
}

/// `c` without the test `b` added.
fn test_dropped(c: &Atlas) -> Atlas {
    let mut d = c.clone();
    d.tests
        .get_or_insert_default()
        .retain(|t| t.name != "tests::discount_halves");
    d
}

fn steps(list: &[(&str, &Atlas)]) -> Vec<Step> {
    list.iter()
        .map(|(sha, a)| Step {
            commit: commit(sha),
            files: vec![],
            atlas: (*a).clone(),
        })
        .collect()
}

#[test]
fn extending_written_data_gives_what_one_assemble_gives() {
    let a = base();
    let mut b = changed(&a);
    let k = b.base.functions.len() - 1;
    b.base.functions[..=k].rotate_right(1);
    assert_eq!(b.base.functions[0].id, "shop_core::discount");
    let c = moved(&b);
    let d = test_dropped(&c);
    // E: discount (first in B's order, last when replayed) and validate go, parse_line and the
    // test come back
    let gone = ["shop_core::discount", "shop_core::validate"];
    let mut e = d.clone();
    e.base.functions.retain(|f| !gone.contains(&f.id.as_str()));
    e.base
        .edges
        .retain(|x| !gone.contains(&x.from.as_str()) && !gone.contains(&x.to.as_str()));
    e.base.commands.retain(|x| !gone.contains(&x.root.as_str()));
    e.base.functions.extend(
        a.base
            .functions
            .iter()
            .filter(|f| f.id == "shop_core::parse_line")
            .cloned(),
    );
    let mut back = c.tests.clone().unwrap_or_default();
    for t in &mut back {
        if let Some(entry) = &mut t.entry {
            entry.retain(|x| !gone.contains(&x.as_str()));
        }
    }
    e.tests = Some(back);
    let list = [
        ("b000001", &b),
        ("c000002", &c),
        ("d000003", &d),
        ("e000004", &e),
    ];
    let full = assemble(a.clone(), steps(&list));
    let part = assemble(a.clone(), steps(&list[..3]));
    // through the file, as build --append reads it
    let part: Atlas = serde_json::from_str(&serde_json::to_string(&part).unwrap()).unwrap();
    let prev = last_snapshot(&part);
    assert_eq!(prev.commit.sha, "d000003");
    let grown = extend(part, prev, steps(&list[3..]));
    assert_eq!(
        serde_json::to_string_pretty(&grown).unwrap(),
        serde_json::to_string_pretty(&full).unwrap()
    );
    // the test left at D and came back at E: added again by E
    let since: Vec<(String, Option<String>)> = full
        .tests
        .iter()
        .flatten()
        .filter(|t| t.name == "tests::discount_halves")
        .map(|t| (t.name.clone(), t.since.clone()))
        .collect();
    assert_eq!(
        since,
        [(
            "tests::discount_halves".to_string(),
            Some("e000004".to_string())
        )]
    );
    // records come back in another order when replayed; the removed ids are sorted either way
    let fx = full.commits.as_ref().unwrap()[3]
        .delta
        .as_ref()
        .and_then(|x| x.functions.as_ref())
        .expect("functions");
    assert_eq!(
        fx.removed.as_deref(),
        Some(
            &[
                "shop_core::discount".to_string(),
                "shop_core::validate".to_string()
            ][..]
        )
    );
    assert!(validate(&serde_json::to_value(&full).unwrap()).ok());
}

#[test]
fn no_change_is_an_empty_delta() {
    let a = base();
    let d = delta(&a.base, &a.base);
    assert!(d.functions.is_none() && d.edges.is_none() && d.commands.is_none());
}

#[test]
fn numstat_lines() {
    let f = numstat("3\t1\tsrc/a.rs\n-\t-\tlogo.png\n");
    assert_eq!(
        f,
        [
            FileChange {
                path: "src/a.rs".into(),
                add: 3,
                del: 1
            },
            FileChange {
                path: "logo.png".into(),
                add: 0,
                del: 0
            }
        ]
    );
}
