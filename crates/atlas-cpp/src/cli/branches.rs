use super::comparisons::{Other, comparisons, end_of, ends, if_parts, is_count_check, pos};
use super::{Branch, Lookup, Pick, Scan, Word};
use crate::parse::At;
use clang::{Entity, EntityKind};

#[derive(Default)]
struct Condition {
    word: Option<Word>,
    literals: Vec<String>,
    // `main`'s words by place, for `argv[2]` and later: (place, string)
    places: Vec<(u32, String)>,
}

impl Condition {
    fn literal(&mut self, w: Word, s: String) {
        if let Some(k) = argv_place(&w) {
            self.places.push((k, s.clone()));
        }
        let later = match (&self.word, argv_place(&w)) {
            (Some(x), Some(k)) => argv_place(x).is_some_and(|j| k > j),
            _ => false,
        };
        if later {
            self.word = Some(w);
            self.literals.clear();
            self.literals.push(s);
        } else if self.word.as_ref().is_none_or(|x| *x == w) {
            self.word = Some(w);
            if !self.literals.contains(&s) {
                self.literals.push(s);
            }
        }
    }
}

impl<'tu> Scan<'_, 'tu> {
    fn condition(&mut self, e: Entity<'tu>, cond: Entity<'tu>) -> Condition {
        let mut found = Vec::new();
        self.node(cond);
        comparisons(cond, None, &mut found);
        let mut result = Condition::default();
        for (side, other) in found {
            let Some(w) = self.word_of(side) else {
                continue;
            };
            match other {
                Other::Lit(s) => result.literal(w, s),
                Other::Field(field) => self.field_lookup(e, field, w),
            }
        }
        result
    }

    fn field_lookup(&mut self, e: Entity<'tu>, field: Entity<'tu>, w: Word) {
        let source = field
            .get_children()
            .first()
            .and_then(|obj| self.row_source(*obj))
            .and_then(|r| r.get_canonical_entity().get_usr());
        if let Some(t) = self.loops.iter().rev().find(|l| !l.is_empty()) {
            for table in t.clone() {
                let external = !self.out.tables.iter().any(|t| t.usr == table);
                if external && source.as_ref().is_none_or(|u| u.0 != table) {
                    continue;
                }
                // with `main`'s own word, another unit's table is looked up in place
                let l = Lookup {
                    external: external && argv_place(&w).is_none(),
                    func: self.func.clone(),
                    table,
                    word: w.clone(),
                    at: pos(&e),
                    guarded: self.guarded,
                };
                if !self.out.lookups.contains(&l) {
                    self.out.lookups.push(l);
                }
            }
        }
    }

    fn prefix(&self, place: Option<u32>, places: &[(u32, String)]) -> Vec<String> {
        // the words before an `argv[n]`: compared in this condition or around it
        let mut prefix = Vec::new();
        if let Some(n) = place {
            for k in 1..n {
                let here = places.iter().find(|(j, _)| *j == k).map(|x| x.1.clone());
                let around = self
                    .argv_ctx
                    .iter()
                    .rev()
                    .find(|(j, _)| *j == k)
                    .map(|x| x.1.clone());
                match here.or(around) {
                    Some(s) => prefix.push(s),
                    None => {
                        prefix.clear();
                        break;
                    }
                }
            }
        }
        prefix
    }

    /// An `if`: a word branch when its condition compares a word with strings, a lookup when it
    /// compares a word with a table's string in a loop over the table.
    pub(super) fn if_stmt(&mut self, e: Entity<'tu>, top: Option<(At, At)>) {
        let (cond, then, other) = if_parts(&e);
        let Some(cond) = cond else { return };
        let (block, top_end) = top.unwrap_or((self.block, end_of(&e)));
        let Condition {
            word,
            literals,
            places,
        } = self.condition(e, cond);
        let place = word.as_ref().and_then(argv_place);
        let prefix = self.prefix(place, &places);
        let pick = self.cli11_pick(cond);
        let saved = (self.branch, self.guarded);
        let ctx_len = self.argv_ctx.len();
        if let Some(then) = then {
            if let Some(w) = word.clone() {
                let body = self.body_of(then);
                if let (Some(n), [one]) = (place, literals.as_slice()) {
                    for (k, s) in prefix.iter().enumerate() {
                        self.argv_ctx
                            .push((u32::try_from(k).unwrap_or(0) + 1, s.clone()));
                    }
                    self.argv_ctx.push((n, one.clone()));
                }
                self.out.branches.push(Branch {
                    func: self.func.clone(),
                    word: w,
                    literals,
                    at: pos(&e),
                    block,
                    top_end,
                    body,
                    ends: ends(&then),
                    guarded: self.guarded,
                    prefix,
                });
                self.branch = Some(pos(&e));
            } else if let Some(n) = pick {
                let body = self.body_of(then);
                self.nodes[n].picks.push(Pick {
                    handler: None,
                    body,
                    ends: ends(&then),
                    at: pos(&e),
                });
            } else if other.is_none() && is_count_check(&cond, &self.params) {
                self.guarded = true;
            }
            self.node(then);
        }
        self.argv_ctx.truncate(ctx_len);
        (self.branch, self.guarded) = saved;
        if let Some(o) = other {
            if o.get_kind() == EntityKind::IfStmt && word.is_some() {
                self.if_stmt(o, Some((block, top_end)));
            } else {
                self.node(o);
            }
        }
    }
}

/// The place of a word of `main`: 1 for `argv[1]`, `n` for `argv[n]`.
fn argv_place(w: &Word) -> Option<u32> {
    match w {
        Word::Argv => Some(1),
        Word::ArgvAt(n) => Some(*n),
        _ => None,
    }
}
