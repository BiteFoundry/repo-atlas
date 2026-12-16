use super::fields::{Fields, Need, Ty, fields};
use super::{Checker, get};
use crate::js::{object_entries, or_question};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::fmt::Write as _;

/// Whether `v` has type `ty` at the top level (array items are checked one by one).
fn shape_ok(v: &Value, ty: Ty) -> bool {
    match ty {
        Ty::Str => v.is_string(),
        Ty::Bool => v.is_boolean(),
        Ty::UInt(max) => v.as_u64().is_some_and(|n| n <= max),
        Ty::Any => true,
        Ty::Obj(_) => v.is_object(),
        Ty::Arr(_) => v.is_array(),
        Ty::Enum(allowed) => v.as_str().is_some_and(|s| allowed.contains(&s)),
    }
}

fn expected(ty: Ty) -> Cow<'static, str> {
    match ty {
        Ty::Str => Cow::Borrowed("문자열"),
        Ty::Bool => Cow::Borrowed("true 또는 false"),
        Ty::UInt(max) if max == u32::MAX as u64 => Cow::Borrowed("0 이상 4294967295 이하 정수"),
        Ty::UInt(max) if max < u32::MAX as u64 => Cow::Owned(format!("0 이상 {max} 이하 정수")),
        Ty::UInt(_) => Cow::Borrowed("0 이상 정수"),
        Ty::Any => Cow::Borrowed("값"),
        Ty::Obj(_) => Cow::Borrowed("객체"),
        Ty::Arr(_) => Cow::Borrowed("배열"),
        Ty::Enum(allowed) => Cow::Owned(format!("{} 중 하나", allowed.join(", "))),
    }
}

/// Where a record sits, as the dotted path field issues report (`base.functions[3].hub`). The
/// walk visits every record, so the text is made only when an issue needs it.
#[derive(Clone, Copy)]
enum Path<'p> {
    Root,
    /// `parent.field`
    Field(&'p Path<'p>, &'p str),
    /// `parent.field[i]`
    Item(&'p Path<'p>, &'p str, usize),
}

impl Path<'_> {
    fn push_to(&self, out: &mut String) {
        match *self {
            Path::Root => {}
            Path::Field(parent, k) => {
                parent.push_to(out);
                if !matches!(parent, Path::Root) {
                    out.push('.');
                }
                out.push_str(k);
            }
            Path::Item(parent, k, i) => {
                Path::Field(parent, k).push_to(out);
                write!(out, "[{i}]").expect("writing to a String");
            }
        }
    }

    fn text(&self) -> String {
        let mut out = String::new();
        self.push_to(&mut out);
        out
    }

    /// The path of field `k` of this record.
    fn field(&self, k: &str) -> String {
        Path::Field(self, k).text()
    }
}

/// The `where` of issues under a root field.
fn child_where(field: &'static str) -> &'static str {
    match field {
        "repo" | "index" | "crates" => "root",
        other => other,
    }
}

pub(super) fn walk_fields(d: &Value) -> Checker {
    let mut ck = Checker::default();
    ck.walk(d, "root", &Path::Root, "root");
    ck
}

impl Checker {
    /// One record: unknown fields, then wrong types, then missing required fields, then the
    /// children in table order.
    fn walk(&mut self, v: &Value, kind: &'static str, path: &Path<'_>, w: &str) {
        let Value::Object(m) = v else { return };
        if kind == "refByFn" {
            self.walk_refs(m, path, w);
            return;
        }
        if kind == "fileHashes" {
            self.walk_string_map(m, path, w);
            return;
        }
        let table = fields(kind);
        self.check_fields(m, table, path, w);
        for &(name, _, need) in table {
            if need == Need::Required && m.get(name).is_none_or(Value::is_null) {
                let p = path.field(name);
                self.err(
                    "field_missing",
                    w,
                    Value::String(p.clone()),
                    format!("필수 필드 없음 {p}"),
                );
            }
        }
        self.walk_children(m, kind, table, path, w);
    }

    fn walk_string_map(&mut self, m: &Map<String, Value>, path: &Path<'_>, w: &str) {
        for (k, value) in object_entries(m) {
            if !value.is_string() {
                let p = path.field(k);
                self.err(
                    "field_type_invalid",
                    w,
                    Value::String(p.clone()),
                    format!("필드 형식 오류 {p}: 문자열이어야 함"),
                );
            }
        }
    }

    fn walk_refs(&mut self, m: &Map<String, Value>, path: &Path<'_>, w: &str) {
        for (fn_id, value) in object_entries(m) {
            if !value.is_array() {
                let p = path.field(fn_id);
                self.err(
                    "field_type_invalid",
                    w,
                    Value::String(p.clone()),
                    format!("필드 형식 오류 {p}: 배열이어야 함"),
                );
                continue;
            }
            for (i, item) in value.as_array().into_iter().flatten().enumerate() {
                if !item.is_object() {
                    let pi = Path::Item(path, fn_id, i).text();
                    self.err(
                        "field_type_invalid",
                        w,
                        Value::String(pi.clone()),
                        format!("필드 형식 오류 {pi}: 객체이어야 함"),
                    );
                    continue;
                }
                self.walk(item, "refUse", &Path::Item(path, fn_id, i), w);
            }
        }
    }

    fn check_fields(&mut self, m: &Map<String, Value>, table: Fields, path: &Path<'_>, w: &str) {
        for (k, value) in object_entries(m) {
            let Some(&(_, ty, need)) = table.iter().find(|(name, _, _)| *name == k) else {
                let p = path.field(k);
                self.err(
                    "field_unknown",
                    w,
                    Value::String(p.clone()),
                    format!("모르는 필드 {p}"),
                );
                continue;
            };
            if need == Need::Checked || value.is_null() {
                continue;
            }
            if !shape_ok(value, ty) {
                let p = path.field(k);
                self.err(
                    "field_type_invalid",
                    w,
                    Value::String(p.clone()),
                    format!("필드 형식 오류 {p}: {}이어야 함", expected(ty)),
                );
            } else if let Ty::Arr(item) = ty {
                for (i, x) in value.as_array().into_iter().flatten().enumerate() {
                    if !shape_ok(x, *item) {
                        let pi = Path::Item(path, k, i).text();
                        self.err(
                            "field_type_invalid",
                            w,
                            Value::String(pi.clone()),
                            format!("필드 형식 오류 {pi}: {}이어야 함", expected(*item)),
                        );
                    }
                }
            }
        }
    }

    fn walk_children(
        &mut self,
        m: &Map<String, Value>,
        kind: &str,
        table: Fields,
        path: &Path<'_>,
        w: &str,
    ) {
        for &(name, ty, _) in table {
            if !matches!(ty, Ty::Obj(_) | Ty::Arr(Ty::Obj(_))) {
                continue;
            }
            let Some(child) = m.get(name) else { continue };
            match ty {
                Ty::Obj(sub) => {
                    let cw = if kind == "root" { child_where(name) } else { w };
                    self.walk(child, sub, &Path::Field(path, name), cw);
                }
                Ty::Arr(Ty::Obj(sub)) => {
                    for (i, x) in child.as_array().into_iter().flatten().enumerate() {
                        let commit_where;
                        let cw = if kind == "root" && name == "commits" {
                            commit_where = format!("commit {}", or_question(get(x, "sha")));
                            &commit_where
                        } else if kind == "root" {
                            child_where(name)
                        } else {
                            w
                        };
                        self.walk(x, sub, &Path::Item(path, name, i), cw);
                    }
                }
                _ => {}
            }
        }
    }
}
