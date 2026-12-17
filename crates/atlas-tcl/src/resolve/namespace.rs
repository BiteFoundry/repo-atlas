use super::*;

impl Graph {
    pub(super) fn lookup(&self, ns: &str, name: &str, sub: Option<&str>) -> Option<String> {
        let full = qualified(ns, name);
        let mut seen = HashSet::new();
        let target = self.lookup_qualified(&full, sub, &mut seen);
        if target.is_some() || full == normalized(name) {
            target
        } else {
            self.lookup_qualified(normalized(name), sub, &mut seen)
        }
    }

    fn lookup_qualified(
        &self,
        full: &str,
        sub: Option<&str>,
        seen: &mut HashSet<Invocation>,
    ) -> Option<String> {
        if let Some(id) = self.export.procs.get(full) {
            return Some(id.clone());
        }
        let (ns, name) = split_name(full);
        let ensemble = self.ensembles.get(full);
        if ensemble.is_none() && !self.namespaces.contains_key(ns) {
            return None;
        }
        // `seen` stops the ensembles and imports that lead back to themselves.
        let key = (full.to_owned(), sub.map(str::to_owned));
        if !seen.insert(key.clone()) {
            return None;
        }
        let target = if let Some(ensemble) = ensemble {
            sub.and_then(|sub| match &ensemble.map {
                Some(map) => {
                    let (head, arg) = map.get(sub)?;
                    self.lookup_qualified(head, arg.as_deref(), seen)
                }
                None => self.lookup_qualified(&qualified(&ensemble.ns, sub), None, seen),
            })
        } else {
            self.namespaces.get(ns).and_then(|local| {
                local.imports.iter().find_map(|(source, pat)| {
                    let exports = &self.namespaces.get(source)?.exports;
                    (name_pattern(pat, name) && exports.iter().any(|p| name_pattern(p, name)))
                        .then(|| self.lookup_qualified(&qualified(source, name), sub, seen))
                        .flatten()
                })
            })
        };
        seen.remove(&key);
        target
    }

    pub(super) fn namespace(&mut self, ns: &str, w: &[Word<'_>]) {
        match arg(w, 1) {
            Some("export") => {
                let exports = &mut self.namespaces.entry(ns.into()).or_default().exports;
                let mut args = w[2..].iter().filter_map(Word::literal).peekable();
                if args.next_if_eq(&"-clear").is_some() {
                    exports.clear();
                }
                exports.extend(args.map(str::to_owned));
            }
            Some("import") => {
                let imports = &mut self.namespaces.entry(ns.into()).or_default().imports;
                let force = arg(w, 2) == Some("-force");
                for pat in w[2 + usize::from(force)..].iter().filter_map(Word::literal) {
                    let full = qualified(ns, pat);
                    let (source, pattern) = split_name(&full);
                    let entry = (source.into(), pattern.into());
                    if force {
                        imports.insert(0, entry);
                    } else {
                        imports.push(entry);
                    }
                }
            }
            Some("ensemble") if arg(w, 2) == Some("create") => self.create_ensemble(ns, &w[3..]),
            _ => {}
        }
    }

    fn create_ensemble(&mut self, ns: &str, options: &[Word<'_>]) {
        let mut name = ns.to_owned();
        let mut map = None;
        for [key, value] in options.as_chunks::<2>().0 {
            match (key.literal(), value.literal()) {
                (Some("-command"), Some(command)) => name = qualified(ns, command),
                (Some("-map"), Some(_)) => {
                    let items = value.text.list();
                    let entries = items.as_chunks::<2>().0.iter().filter_map(|[sub, target]| {
                        let (head, arg) = invocation(&target.text.list())?;
                        Some((sub.literal()?.into(), (qualified(ns, &head), arg)))
                    });
                    map = Some(entries.collect());
                }
                _ => {}
            }
        }
        self.ensembles.insert(name, Ensemble { ns: ns.into(), map });
    }
}
