use super::*;

/// Changed functions in comparison order: added and modified ones in head order, then removed
/// ones in base order.
pub fn changes<'a>(b: &Snapshot<'a>, h: &Snapshot<'a>) -> FxIndexMap<&'a str, Change> {
    let mut status = FxIndexMap::default();
    for (&id, f) in &h.functions {
        match b.functions.get(id) {
            None => {
                status.insert(id, Add);
            }
            Some(old) if old.hash != f.hash => {
                status.insert(id, Mod);
            }
            Some(_) => {}
        }
    }
    for &id in b.functions.keys() {
        if !h.functions.contains_key(id) {
            status.insert(id, Del);
        }
    }
    status
}

/// Edges of `s` whose (from, to, kind) `other` does not have, grouped by source in `s` order.
/// Lists are short, so each is compared with the other snapshot's list for the same source.
fn edges_missing_from<'a>(s: &Snapshot<'a>, other: &Snapshot<'a>) -> Vec<(&'a str, &'a Edge)> {
    let mut out = Vec::new();
    for (&a, es) in &s.edges {
        let theirs = other.edges.get(a);
        for &e in es {
            if theirs.is_none_or(|l| !l.iter().any(|x| x.to == e.to && x.kind == e.kind)) {
                out.push((a, e));
            }
        }
    }
    out
}

fn addr(e: &Edge) -> usize {
    std::ptr::from_ref(e) as usize
}

/// The head snapshot with what the comparison removed put back and marked, as the viewer shows a
/// comparison (`U` in the viewer): removed functions go to the end in base order, removed edges to
/// the end of their source's list. Shortest paths do not take removed edges.
pub struct Merged<'a> {
    pub view: View<'a>,
    pub changes: FxIndexMap<&'a str, Change>,
    /// The base version of each modified function
    pub previous: HashMap<&'a str, &'a Function>,
    edges_added: HashSet<usize>,
    edges_removed: HashSet<usize>,
    pub commands_added: HashSet<&'a str>,
}

impl<'a> Merged<'a> {
    pub fn new(b: &Snapshot<'a>, h: &Snapshot<'a>) -> Self {
        Self::build(b, h, None)
    }

    /// `new` with a graph that finds nodes through the atlas's numbers.
    pub fn with_ids(b: &Snapshot<'a>, h: &Snapshot<'a>, ids: &Arc<Ids<'a>>) -> Self {
        Self::build(b, h, Some(ids))
    }

    fn build(b: &Snapshot<'a>, h: &Snapshot<'a>, ids: Option<&Arc<Ids<'a>>>) -> Self {
        let changes = changes(b, h);
        let mut s = h.clone();
        let mut previous = HashMap::new();
        for (&id, &c) in &changes {
            match c {
                Del => {
                    s.functions.insert(id, b.functions[id]);
                }
                Mod => {
                    previous.insert(id, b.functions[id]);
                }
                Add => {}
            }
        }
        let edges_added = edges_missing_from(h, b)
            .into_iter()
            .map(|(_, e)| addr(e))
            .collect();
        let mut edges_removed = HashSet::new();
        for (a, e) in edges_missing_from(b, h) {
            s.edges.entry(a).or_default().push(e);
            edges_removed.insert(addr(e));
        }
        let base_cmds: HashSet<&str> = b.commands.iter().map(|c| c.id.as_str()).collect();
        let commands_added = h
            .commands
            .iter()
            .map(|c| c.id.as_str())
            .filter(|id| !base_cmds.contains(id))
            .collect();
        let hidden = |e: &Edge| edges_removed.contains(&addr(e));
        let view = match ids {
            Some(ids) => View::with_ids(s, ids, hidden),
            None => View::with_hidden(s, hidden),
        };
        Self {
            view,
            changes,
            previous,
            edges_added,
            edges_removed,
            commands_added,
        }
    }

    /// "add" or "del" for an edge of the merged snapshot, None when both snapshots have it.
    pub fn edge_mark(&self, e: &Edge) -> Option<&'static str> {
        if self.edges_removed.contains(&addr(e)) {
            Some("del")
        } else if self.edges_added.contains(&addr(e)) {
            Some("add")
        } else {
            None
        }
    }
}

fn edge_key(from: &str, to: &str, kind: EdgeKind) -> String {
    format!("{from}>{to}:{}", kind.as_str())
}

/// The edges head added and removed against base, as `edge_key`s. Removed edges are listed
/// where the viewer appends them: under their source in head order.
pub(super) fn edge_changes(b: &Snapshot<'_>, h: &Snapshot<'_>) -> (Vec<String>, Vec<String>) {
    let edges_added: Vec<String> = edges_missing_from(h, b)
        .into_iter()
        .map(|(a, e)| edge_key(a, &e.to, e.kind))
        .collect();
    let mut removed_by_source: FxIndexMap<&str, Vec<String>> =
        h.edges.keys().map(|&k| (k, Vec::new())).collect();
    for (a, e) in edges_missing_from(b, h) {
        removed_by_source
            .entry(a)
            .or_default()
            .push(edge_key(a, &e.to, e.kind));
    }
    let edges_removed: Vec<String> = removed_by_source.into_values().flatten().collect();
    (edges_added, edges_removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn atlas(kind: &str) -> Atlas {
        let f = |id: &str| {
            json!({"id": id, "crate": "app", "name": id, "file": "src/a.rs", "line": 1,
                   "code": "", "hash": "h"})
        };
        Atlas::from_value(json!({
            "schema": atlas_model::SCHEMA, "repo": {"name": "t"},
            "crates": [{"id": "app", "name": "app"}],
            "base": {
                "commit": {"sha": "abc"}, "functions": [f("f"), f("a"), f("b")], "commands": [],
                "edges": [{"from": "f", "to": "a", "kind": kind},
                          {"from": "f", "to": "b", "kind": "call"}],
            },
        }))
        .expect("atlas")
    }

    #[test]
    fn an_edge_of_another_kind_is_removed_and_added() {
        let (base, head) = (atlas("call"), atlas("spawn"));
        let (b, h) = (History::new(&base), History::new(&head));
        let (b, h) = (b.snapshot(0), h.snapshot(0));
        assert_eq!(
            edge_changes(&b, &h),
            (vec!["f>a:spawn".to_string()], vec!["f>a:call".to_string()])
        );
        assert_eq!(edge_changes(&b, &b), (vec![], vec![]));
        let merged = Merged::new(&b, &h);
        let marks: Vec<_> = (merged.view.snapshot.edges["f"].iter())
            .map(|e| (e.to.as_str(), e.kind.as_str(), merged.edge_mark(e)))
            .collect();
        assert_eq!(
            marks,
            [
                ("a", "spawn", Some("add")),
                ("b", "call", None),
                ("a", "call", Some("del")),
            ]
        );
    }
}
