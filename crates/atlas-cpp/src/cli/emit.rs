use super::{Adapters, Cand, Graph, Inline, Out};
use atlas_model::fx::FxHashMap;
use atlas_model::schema::Command;

/// The commands and the report of the candidates: a command with commands below it is a group,
/// unless the words below are looked at only when there are some (the function does its own
/// work without one).
pub(super) fn emit(g: &Graph, cands: &[Cand], inline: &[Inline]) -> Out {
    let n = g.keys.len();
    let below = |words: &Vec<String>| {
        cands
            .iter()
            .map(|c| (&c.words, c.guarded))
            .chain(inline.iter().map(|x| (&x.0, x.3)))
            .any(|(w, guarded)| !guarded && w.len() > words.len() && w.starts_with(words))
    };
    let mut kept: Vec<&Cand> = cands
        .iter()
        .filter(|c| c.root.is_some() && !c.words.is_empty() && !below(&c.words))
        .collect();
    kept.sort_by(|a, b| {
        (a.words.join(" "), &a.file, a.line, a.root).cmp(&(
            b.words.join(" "),
            &b.file,
            b.line,
            b.root,
        ))
    });
    kept.dedup_by(|a, b| {
        a.words == b.words && a.root == b.root && a.file == b.file && a.line == b.line
    });

    let mut report = Adapters::default();
    let mut commands: Vec<Command> = Vec::new();
    let mut count: FxHashMap<String, usize> = FxHashMap::default();
    let mut places: FxHashMap<String, Vec<String>> = FxHashMap::default();
    for c in &kept {
        let Some(root) = c.root.filter(|&r| r < n) else {
            continue;
        };
        let path = c.words.join(" ");
        let k = count.entry(path.clone()).or_default();
        *k += 1;
        let reg = format!("{}:{}", c.file, c.line);
        places.entry(path.clone()).or_default().push(reg.clone());
        let label = if *k == 1 {
            path.clone()
        } else {
            format!("{path} #{k}")
        };
        commands.push(Command {
            id: label.clone(),
            group: "CLI".into(),
            verb: "CLI".into(),
            label,
            root: g.ids[root].clone(),
            desc: c.desc.clone().or_else(|| (g.summaries)(root)),
            reg: Some(reg),
        });
    }
    let mut paths: Vec<&String> = places.keys().collect();
    paths.sort();
    for p in paths {
        if places[p].len() > 1 {
            report
                .command_collisions
                .push(format!("{p}: {}", places[p].join(", ")));
        }
    }
    let mut inl: Vec<String> = inline
        .iter()
        .filter(|x| !x.0.is_empty() && !below(&x.0))
        .map(|(w, f, l, _)| format!("{} {f}:{l}", w.join(" ")))
        .collect();
    inl.sort();
    inl.dedup();
    report.inline_handlers = inl;
    report.subcommands = commands.len();
    Out { commands, report }
}
