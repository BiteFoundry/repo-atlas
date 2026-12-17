use super::{Class, Decl, Facts, MacroVar, Reg, SigAssign, SigCall};
use crate::indirect::with_file;
use crate::parse::{Scope, is_class, is_function, origin};
use clang::source::{Location, SourceLocation};
use clang::{Accessibility, Entity, EntityKind, EntityVisitResult, Visibility};
use std::collections::HashMap;
use std::path::PathBuf;

const REGISTRATIONS: [&str; 7] = [
    "MakeAndRegisterTestInfo",
    "AddTestPattern",
    "AddTestSuiteInstantiation",
    "Register",
    "AddTestName",
    "AutoReg",
    "regTest",
];
const SIGNAL_FUNCS: [&str; 4] = ["signal", "bsd_signal", "sigset", "sigaction"];

struct Scanner<'a> {
    scope: &'a Scope,
    c_unit: bool,
    files: HashMap<PathBuf, Option<String>>,
    out: Facts,
}

pub(crate) fn scan_children(children: &[Entity], scope: &Scope, c_unit: bool) -> Facts {
    let mut s = Scanner {
        scope,
        c_unit,
        files: HashMap::new(),
        out: Facts::default(),
    };
    s.decls(children);
    s.out
}

fn usr(e: &Entity) -> Option<String> {
    e.get_usr().map(|u| u.0)
}

fn plain(n: &str) -> &str {
    n.split('<').next().unwrap_or(n)
}

impl Scanner<'_> {
    /// The repository file (relative) an entity is written in, by its expansion location.
    fn file_of(&mut self, e: &Entity) -> Option<(String, u32)> {
        let x = e.get_location()?.get_expansion_location();
        let path = x.file?.get_path();
        let rel = match self.files.get(&path) {
            Some(r) => r.clone(),
            None => {
                let r = self.scope.relative(&path);
                self.files.insert(path, r.clone());
                r
            }
        };
        rel.map(|r| (r, x.line))
    }

    /// The macro a named declaration is written by: the identifier at its expansion location
    /// when that is not its own name (libclang gives a macro-made name no spelling location of
    /// its own).
    fn macro_of(&mut self, e: &Entity) -> Option<String> {
        let x = e.get_location()?.get_expansion_location();
        let path = self.scope.resolve_disk_path(&x.file?.get_path());
        let word = with_file(path, |bytes| {
            let rest = bytes.get(x.offset as usize..)?;
            let rest = String::from_utf8_lossy(&rest[..rest.len().min(256)]);
            let word: String = (rest.chars())
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            Some(word)
        })?;
        (!word.is_empty() && Some(&word) != e.get_name().as_ref()).then_some(word)
    }

    fn c_linkage(&self, e: &Entity) -> bool {
        if self.c_unit {
            return true;
        }
        let mut p = e.get_lexical_parent();
        while let Some(x) = p {
            match x.get_kind() {
                EntityKind::LinkageSpec => return true,
                EntityKind::TranslationUnit => break,
                _ => p = x.get_lexical_parent(),
            }
        }
        false
    }

    fn decls(&mut self, children: &[Entity]) {
        for &e in children {
            let k = e.get_kind();
            match e.get_location() {
                Some(l) if l.is_in_system_header() && self.file_of(&e).is_none() => continue,
                None => continue,
                _ => {}
            }
            if is_function(k) {
                self.function(e);
            } else if k == EntityKind::VarDecl {
                self.variable(e);
            } else if is_class(k) {
                if self.file_of(&e).is_some() {
                    self.class(e);
                    self.decls(&e.get_children());
                }
            } else if matches!(
                k,
                EntityKind::Namespace | EntityKind::LinkageSpec | EntityKind::UnexposedDecl
            ) {
                self.decls(&e.get_children());
            }
        }
    }

    fn function(&mut self, e: Entity) {
        let Some((file, line)) = self.file_of(&e) else {
            return;
        };
        let Some(u) = usr(&e) else { return };
        let mut vis = None;
        for a in e.get_children() {
            match a.get_kind() {
                EntityKind::VisibilityAttr => {
                    vis = Some(
                        match e.get_visibility() {
                            Some(Visibility::Hidden) => "hidden",
                            Some(Visibility::Protected) => "protected",
                            _ => "default",
                        }
                        .to_string(),
                    );
                }
                EntityKind::DllExport => vis = Some("dllexport".into()),
                _ => {}
            }
        }
        let member = e
            .get_semantic_parent()
            .is_some_and(|p| is_class(p.get_kind()));
        let c = self.c_linkage(&e) && !member;
        if c || vis.is_some() {
            self.out.decls.push(Decl {
                usr: u.clone(),
                file: file.clone(),
                line,
                c,
                vis,
            });
        }
        if e.is_definition() {
            let holder = e
                .get_semantic_parent()
                .filter(|p| is_class(p.get_kind()))
                .and_then(|p| usr(&p));
            self.body(e, &u, holder);
        }
    }

    /// Registration calls, signal registrations and `sa_handler` assignments in a body.
    fn body(&mut self, e: Entity, caller: &str, holder: Option<String>) {
        let mut calls = Vec::new();
        let mut assigns = Vec::new();
        e.visit_children(|c, _| {
            match c.get_kind() {
                EntityKind::CallExpr => calls.push(c),
                EntityKind::BinaryOperator => assigns.push(c),
                _ => {}
            }
            EntityVisitResult::Recurse
        });
        for c in calls {
            let Some(r) = c.get_reference() else { continue };
            let name = r.get_name().unwrap_or_default();
            if SIGNAL_FUNCS.contains(&name.as_str()) {
                self.signal_call(c, r, &name, caller);
            } else if REGISTRATIONS.contains(&name.as_str()) {
                self.registration(c, r, holder.clone());
            }
        }
        for a in assigns {
            self.assignment(a, caller);
        }
    }

    fn signal_call(&mut self, c: Entity, callee: Entity, name: &str, caller: &str) {
        // the C library's, not a repository function of the same name
        if self.file_of(&callee).is_some() {
            return;
        }
        let Some((file, line)) = self.file_of(&c) else {
            return;
        };
        let args = c.get_arguments().unwrap_or_default();
        if args.len() < 2 {
            return;
        }
        let mut signal = tokens(&args[0]).join("");
        if signal.is_empty() {
            // inside a macro the arguments have no tokens of their own; the call's first argument
            let t = tokens(&c);
            let open = t.iter().position(|x| x == "(").map_or(0, |i| i + 1);
            signal = t[open.min(t.len())..]
                .iter()
                .take_while(|x| *x != ",")
                .cloned()
                .collect();
        }
        let (mut handler, mut act) = (None, None);
        if name == "sigaction" {
            act = referenced_var(&args[1]);
        } else {
            handler = function_refs(&args[1]).into_iter().next();
        }
        self.out.signals.push(SigCall {
            func: name.to_string(),
            caller: caller.to_string(),
            file,
            line,
            signal,
            handler,
            act,
        });
    }

    fn assignment(&mut self, a: Entity, caller: &str) {
        let kids = a.get_children();
        let (Some(lhs), Some(rhs)) = (kids.first(), kids.get(1)) else {
            return;
        };
        if lhs.get_kind() != EntityKind::MemberRefExpr {
            return;
        }
        let field = lhs.get_name().unwrap_or_default();
        if field != "sa_handler" && field != "sa_sigaction" {
            return;
        }
        let toks = tokens(&a);
        if toks.get(tokens(lhs).len()).map(String::as_str) != Some("=") {
            return;
        }
        let (Some(var), Some(handler)) =
            (referenced_var(lhs), function_refs(rhs).into_iter().next())
        else {
            return;
        };
        let Some((file, line)) = self.file_of(&a) else {
            return;
        };
        self.out.assigns.push(SigAssign {
            caller: caller.to_string(),
            var,
            handler,
            file,
            line,
        });
    }

    fn registration(&mut self, c: Entity, callee: Entity, holder: Option<String>) {
        let Some((file, line)) = self.file_of(&c) else {
            return;
        };
        let parent = callee.get_semantic_parent();
        let class = parent
            .and_then(|p| p.get_name())
            .map(|n| plain(&n).to_string())
            .unwrap_or_default();
        let targs = parent
            .and_then(|p| p.get_type())
            .and_then(|t| t.get_template_argument_types())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|t| t.and_then(|t| t.get_declaration()).and_then(|d| usr(&d)))
            .collect();
        let me = file.rsplit('/').next().unwrap_or(&file).to_string();
        let args = c
            .get_arguments()
            .unwrap_or_default()
            .iter()
            .map(|a| strings(a, &me))
            .collect();
        let name = callee.get_name().unwrap_or_default();
        self.out.regs.push(Reg {
            name: plain(&name).to_string(),
            class,
            targs,
            args,
            refs: function_refs(&c),
            holder,
            file,
            line,
        });
    }

    fn variable(&mut self, e: Entity) {
        let Some((file, line)) = self.file_of(&e) else {
            return;
        };
        let holder = e
            .get_semantic_parent()
            .filter(|p| is_class(p.get_kind()))
            .and_then(|p| usr(&p));
        let mut calls = Vec::new();
        e.visit_children(|c, _| {
            if c.get_kind() == EntityKind::CallExpr {
                calls.push(c);
            }
            EntityVisitResult::Recurse
        });
        for c in calls {
            let Some(r) = c.get_reference() else { continue };
            let name = r.get_name().unwrap_or_default();
            if REGISTRATIONS.contains(&plain(&name)) {
                self.registration(c, r, holder.clone());
            }
        }
        if let Some(m) = self.macro_of(&e) {
            let refs = function_refs(&e);
            if !refs.is_empty() {
                let me = file.rsplit('/').next().unwrap_or(&file).to_string();
                self.out.macro_vars.push(MacroVar {
                    macro_name: m,
                    refs,
                    strings: strings(&e, &me),
                    file,
                    line,
                });
            }
        }
    }

    fn class(&mut self, e: Entity) {
        if !e.is_definition() {
            return;
        }
        let (Some((file, line)), Some(u)) = (self.file_of(&e), usr(&e)) else {
            return;
        };
        let mut exported = false;
        let mut bases = Vec::new();
        let mut public = Vec::new();
        for c in e.get_children() {
            match c.get_kind() {
                EntityKind::VisibilityAttr => {
                    exported |= e.get_visibility() == Some(Visibility::Default);
                }
                EntityKind::DllExport => exported = true,
                EntityKind::BaseSpecifier => {
                    if let Some(b) = c.get_definition().or_else(|| c.get_reference()) {
                        let b = origin(b);
                        if let Some(bu) = usr(&b) {
                            bases.push(bu);
                        }
                    }
                }
                k if is_function(k) => {
                    if c.get_accessibility() == Some(Accessibility::Public)
                        && let (Some(mu), Some(l)) = (usr(&c), c.get_location())
                    {
                        public.push((mu, l.get_expansion_location().line));
                    }
                }
                _ => {}
            }
        }
        exported = exported || self.export_head(&e);
        self.out.classes.push(Class {
            usr: u,
            file,
            line,
            exported,
            bases,
            public,
        });
    }
}

impl Scanner<'_> {
    /// `class NAME_EXPORT Name`: an export macro (empty in a static build) right before the
    /// unqualified name; `class ALIGN_AS(64) Name` and `struct Outer::Inner` are not exports. The
    /// head is read from the file when the class is written there plainly, else by tokens.
    fn export_head(&self, e: &Entity) -> bool {
        let name = e.get_name().unwrap_or_default();
        if let Some(r) = e.get_range()
            && let (Some(a), Some(b)) = (written(r.get_start()), written(r.get_end()))
            && a.file == b.file
            && let Some(head) = self.head_text(a, b)
        {
            return exports(head_tokens(&head), &name);
        }
        let t = tokens(e);
        let head = t.iter().position(|x| x == "{").unwrap_or(t.len());
        exports(t[..head].iter().map(String::as_str), &name)
    }

    /// The source from `a` to the first `{` before `b`, when no comment or directive is in it.
    fn head_text(&self, a: Location, b: Location) -> Option<String> {
        let path = self.scope.resolve_disk_path(&a.file?.get_path());
        with_file(path, |bytes| {
            let text = bytes.get(a.offset as usize..b.offset as usize)?;
            let head = &text[..text.iter().position(|&c| c == b'{')?];
            let hidden = head.windows(2).any(|w| w == b"//" || w == b"/*") || head.contains(&b'#');
            (!hidden).then(|| String::from_utf8_lossy(head).into_owned())
        })
    }
}

/// Where `l` is in its file, when no macro writes it.
fn written(l: SourceLocation) -> Option<Location> {
    let (s, f, x) = (
        l.get_spelling_location(),
        l.get_file_location(),
        l.get_expansion_location(),
    );
    let same = |a: Location, b: Location| (a.file, a.offset) == (b.file, b.offset);
    (f.file.is_some() && same(s, f) && same(f, x)).then_some(f)
}

/// The tokens of a class head as written: words, and each other character but whitespace.
fn head_tokens(text: &str) -> impl Iterator<Item = &str> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut rest = text;
    std::iter::from_fn(move || {
        rest = rest.trim_start();
        let c = rest.chars().next()?;
        let len = if word(c) {
            rest.find(|c| !word(c)).unwrap_or(rest.len())
        } else {
            c.len_utf8()
        };
        let (token, tail) = rest.split_at(len);
        rest = tail;
        Some(token)
    })
}

/// Whether `class`, `struct` or `union`, an export macro and `name` follow each other.
fn exports<'s>(mut tokens: impl Iterator<Item = &'s str>, name: &str) -> bool {
    let (mut a, mut b) = ("", "");
    tokens.any(|c| {
        let hit = matches!(a, "class" | "struct" | "union") && export_macro(b) && c == name;
        (a, b) = (b, c);
        hit
    })
}

/// A macro named as an export marker: `TK_API`, `LEVELDB_EXPORT`, `GTEST_API_`, `EXPORT_API`.
fn export_macro(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && s.split('_')
            .any(|w| matches!(w, "EXPORT" | "EXPORTS" | "API" | "DLL" | "EXTERN"))
}

fn tokens(e: &Entity) -> Vec<String> {
    e.get_range()
        .map(|r| r.tokenize().iter().map(|t| t.get_spelling()).collect())
        .unwrap_or_default()
}

/// The USRs of the functions named under `e`, in order (templates mapped to their template).
fn function_refs(e: &Entity) -> Vec<String> {
    let mut out = Vec::new();
    let mut take = |c: Entity| {
        if matches!(
            c.get_kind(),
            EntityKind::DeclRefExpr | EntityKind::MemberRefExpr
        ) && let Some(r) = c.get_reference()
            && is_function(r.get_kind())
            && let Some(u) = usr(&origin(r))
            && !out.contains(&u)
        {
            out.push(u);
        }
    };
    take(*e);
    e.visit_children(|c, _| {
        take(c);
        EntityVisitResult::Recurse
    });
    out
}

/// The variable (or member) an expression like `&act`, `act.sa_handler` or `this->act_` is about.
fn referenced_var(e: &Entity) -> Option<String> {
    let mut found = None;
    let skip = ["sa_handler", "sa_sigaction", "__sigaction_handler"];
    let mut look = |c: Entity| {
        if found.is_none()
            && matches!(
                c.get_kind(),
                EntityKind::DeclRefExpr | EntityKind::MemberRefExpr
            )
            && let Some(r) = c.get_reference()
            && matches!(
                r.get_kind(),
                EntityKind::VarDecl | EntityKind::ParmDecl | EntityKind::FieldDecl
            )
            && !skip.contains(&r.get_name().unwrap_or_default().as_str())
        {
            found = usr(&r);
        }
    };
    look(*e);
    e.visit_children(|c, _| {
        look(c);
        EntityVisitResult::Recurse
    });
    found
}

/// The string literals under `e`, in order, without the ones naming the file (`__FILE__`).
fn strings(e: &Entity, file_name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut take = |c: Entity| {
        if c.get_kind() == EntityKind::StringLiteral {
            let s = match c.evaluate() {
                Some(clang::EvaluationResult::String(s)) => s.to_string_lossy().into_owned(),
                _ => {
                    let d = c.get_display_name().unwrap_or_default();
                    d.trim_matches('"').to_string()
                }
            };
            if !s
                .rsplit_once(['/', '\\'])
                .is_some_and(|(_, leaf)| leaf == file_name)
            {
                out.push(s);
            }
        }
    };
    take(*e);
    e.visit_children(|c, _| {
        take(c);
        EntityVisitResult::Recurse
    });
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_export_macro_before_a_brace_in_a_comment() {
        let src = "#define TK_API
class TK_API Widget // {
{
public:
  void run();
};
class TK_API Gadget {
public:
  void run();
};
class Plain {
public:
  void run();
};
";
        let (tu, _) = crate::indirect::tests::resolved_graph("scanner-head", src);
        let exported = |usr: &str| {
            let c = tu.tests_api.classes.iter().find(|c| c.usr == usr);
            c.expect("class").exported
        };
        assert!(exported("c:@S@Widget"));
        assert!(exported("c:@S@Gadget"));
        assert!(!exported("c:@S@Plain"));
    }
}
