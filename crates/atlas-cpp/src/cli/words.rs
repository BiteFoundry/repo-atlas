use super::comparisons::{
    args_of, called, int_value, literal, member_of, name_of, receiver, unwrap,
};
use super::{Scan, Word};
use crate::tables::{self};
use clang::{Entity, EntityKind};

impl<'tu> Scan<'_, 'tu> {
    pub(super) fn param_index(&self, r: &Entity) -> Option<u32> {
        self.params
            .iter()
            .position(|p| p == r)
            .and_then(|i| u32::try_from(i).ok())
    }

    /// The word a value is, when it is one.
    pub(super) fn word_of(&mut self, e: Entity<'tu>) -> Option<Word> {
        let e = unwrap(e);
        match e.get_kind() {
            EntityKind::DeclRefExpr => self.reference_word(e),
            EntityKind::ArraySubscriptExpr => self.subscript_word(e),
            EntityKind::CallExpr => self.call_word(e),
            _ => None,
        }
    }

    fn reference_word(&mut self, e: Entity<'tu>) -> Option<Word> {
        let r = e.get_reference()?;
        match r.get_kind() {
            EntityKind::ParmDecl => {
                let i = self.param_index(&r)?;
                (!self.main).then_some(Word::Param(i))
            }
            EntityKind::VarDecl => {
                if let Some(w) = self.locals.get(&r) {
                    return Some(w.clone());
                }
                if r.get_name().as_deref() == Some("optarg") && !self.in_repo(&r) {
                    return self.case.clone().map(Word::Optarg);
                }
                None
            }
            _ => None,
        }
    }

    fn subscript_word(&self, e: Entity<'tu>) -> Option<Word> {
        let k = e.get_children();
        if k.len() != 2 {
            return None;
        }
        let base = unwrap(k[0]);
        if base.get_kind() != EntityKind::DeclRefExpr {
            return None;
        }
        let r = base.get_reference()?;
        let i = self.param_index(&r)?;
        let index = tables::strip(k[1]);
        let optind = index.get_kind() == EntityKind::DeclRefExpr
            && index.get_name().as_deref() == Some("optind");
        let n = if index.get_kind() == EntityKind::IntegerLiteral {
            int_value(&index)
        } else {
            None
        };
        // `argv[i]` in a loop over the words (`for (int i = 1; i < argc; i++)`)
        let counter = index.get_kind() == EntityKind::DeclRefExpr
            && !self.loops.is_empty()
            && index
                .get_reference()
                .is_some_and(|v| v.get_kind() == EntityKind::VarDecl);
        if self.main {
            return main_word(i, n, optind || counter);
        }
        (n.is_some() || optind).then_some(Word::Param(i))
    }

    fn call_word(&self, e: Entity<'tu>) -> Option<Word> {
        let r = e.get_reference()?;
        let n = name_of(&r);
        if n == "operator[]" {
            let k = e.get_children();
            let base = unwrap(*k.first()?);
            let index = tables::strip(*k.last()?);
            if base.get_kind() != EntityKind::DeclRefExpr
                || index.get_kind() != EntityKind::IntegerLiteral
            {
                return None;
            }
            let i = self.param_index(&base.get_reference()?)?;
            return (!self.main).then_some(Word::Param(i));
        }
        if n == "as" && member_of(&r, "cxxopts", "OptionValue") {
            let sub = tables::strip(receiver(&e)?);
            let s = called(&sub)?;
            if name_of(&s) != "operator[]" {
                return None;
            }
            let key = sub.get_children().last().and_then(literal)?;
            return self
                .positional
                .contains(&key)
                .then(|| Word::Positional(self.program.clone()));
        }
        None
    }

    /// A local made from a word, or from a call given `argv[0]` (`cli_base_name(argv[0])`).
    pub(super) fn local_word(&mut self, init: Entity<'tu>) -> Option<Word> {
        if let Some(w) = self.word_of(init) {
            return Some(w);
        }
        let e = unwrap(init);
        if e.get_kind() == EntityKind::CallExpr {
            for a in args_of(&e) {
                if self.word_of(a) == Some(Word::Argv0) {
                    return Some(Word::Argv0);
                }
            }
        }
        None
    }
}

fn main_word(i: u32, n: Option<i64>, dynamic: bool) -> Option<Word> {
    if i != 1 {
        return None;
    }
    match (n, dynamic) {
        (Some(0), _) => Some(Word::Argv0),
        (Some(1), _) | (_, true) => Some(Word::Argv),
        (Some(k), _) if (2..=8).contains(&k) => {
            Some(Word::ArgvAt(u32::try_from(k).unwrap_or(u32::MAX)))
        }
        _ => None,
    }
}
