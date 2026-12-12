use super::*;

fn towards<'a>(g: &Graph<'a>, ids: &[&str]) -> (Vec<&'a str>, Option<Toward>) {
    let found: Vec<(Node, &'a str)> = ids
        .iter()
        .filter_map(|id| g.node(id).map(|n| (n, g.id(n))))
        .collect();
    if found.is_empty() {
        return (Vec::new(), None);
    }
    let t = g.toward(&found.iter().map(|&(n, _)| n).collect::<Vec<_>>());
    (found.into_iter().map(|(_, id)| id).collect(), Some(t))
}

fn new_command(id: &str, root: &str) -> Impact<'static> {
    Impact {
        command: id.to_owned(),
        kind: ImpactKind::New,
        d: 1,
        ind: 0,
        via: root.to_owned(),
        path: vec![root.to_owned()],
        edges: Vec::new(),
        group: None,
    }
}

impl<'a> Engine<'a> {
    /// The nearest changed function each command reaches, as one `Impact` per affected command.
    pub(super) fn impact(&self, cmp: &Compared<'_, 'a>) -> Vec<Impact<'a>> {
        let (b, h, gh) = (cmp.b, cmp.h, &cmp.gh);
        let (changed, gone, groups) = (&cmp.changed[..], &cmp.gone[..], &cmp.groups[..]);
        let (base_cmds, commands_added) = (&cmp.base_cmds, &cmp.commands_added);
        // One search backwards from the changed functions (earlier in change order wins at equal
        // distance), one from the removed ones in the base snapshot; each command's path is then
        // walked forward from its handler.
        let (h_targets, h_toward) = towards(gh, changed);
        // the base graph matters only for removed functions
        let gb = (!gone.is_empty()).then(|| Graph::with_ids(b, &self.ids, |_| false));
        let (b_targets, b_toward) = match &gb {
            Some(g) => towards(g, gone),
            None => (Vec::new(), None),
        };
        // a coupled function's own search, made when a command first needs it
        let mut coupled: HashMap<&str, Option<Toward>> = HashMap::new();
        let mut impact: Vec<Impact<'a>> = Vec::new();
        for &c in &h.commands {
            let found = |g: &Graph<'a>, t: &Toward, targets: &[&'a str]| {
                let root = g.node(&c.root)?;
                let (nodes, edges) = g.walk(root, t)?;
                let r = root as usize;
                Some((
                    t.hops[r] + 1,
                    t.ind[r],
                    targets[t.first[r] as usize],
                    nodes,
                    edges,
                ))
            };
            let mut best = h_toward
                .as_ref()
                .and_then(|t| found(gh, t, &h_targets))
                .map(|x| (x, gh));
            if base_cmds.contains(c.id.as_str())
                && let Some(gb) = &gb
                && let Some(t) = &b_toward
                && let Some(x) = found(gb, t, &b_targets)
                && best
                    .as_ref()
                    .is_none_or(|(y, _)| x.0 < y.0 || (x.0 == y.0 && x.1 < y.1))
            {
                best = Some((x, gb));
            }
            let mut kind = None;
            let mut group = None;
            if commands_added.contains(&c.id) {
                impact.push(new_command(&c.id, &c.root));
                continue;
            }
            if best.is_none()
                && let Some(root) = gh.node(&c.root)
            {
                'groups: for g in groups {
                    for id in &g.functions {
                        let Some(n) = gh.node(id) else { continue };
                        let t = coupled
                            .entry(gh.id(n))
                            .or_insert_with(|| Some(gh.toward(&[n])));
                        if let Some(t) = t.as_ref()
                            && t.hops[root as usize] != u32::MAX
                        {
                            best = found(gh, t, &[gh.id(n)]).map(|x| (x, gh));
                            kind = Some(ImpactKind::Data);
                            group = Some(g.id.clone());
                            break 'groups;
                        }
                    }
                }
            }
            if let Some(((d, ind, via, nodes, edges), g)) = best {
                impact.push(Impact {
                    command: c.id.clone(),
                    kind: kind.unwrap_or(if ind > 0 {
                        ImpactKind::Ind
                    } else {
                        ImpactKind::Dir
                    }),
                    d,
                    ind,
                    via: via.to_string(),
                    path: nodes.into_iter().map(|n| g.id(n).to_string()).collect(),
                    edges,
                    group,
                });
            }
        }
        impact.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.d.cmp(&b.d)));
        impact
    }
}
