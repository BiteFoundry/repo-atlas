//! [`read_validated`]: a data file read and checked as typed records, with neither its text nor a
//! `serde_json::Value` of it in memory.

use super::{Report, beside, validate_atlas};
use crate::json::{self, read::Reader};
use crate::schema::{Atlas, ReadOptions, Reading};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};

/// How many outer levels the data files have on lines of their own: as `build` writes them, as
/// `JSON.stringify(v, null, 1)` does, and compact.
const LAYOUTS: [usize; 3] = [4, usize::MAX, 0];

/// The records in `file`, which has `len` bytes, and the report [`super::validate`] gives for it.
///
/// Typed records do not show everything that validator looks at: an explicit `null`, a repeated key
/// or the order of a map is lost on them. So the report counts only when the records are written
/// as exactly the bytes they were read from. `None` is for every other file, valid or not, and says
/// nothing about it: that one has to be read as a `Value`.
pub fn read_validated<F: Read + Seek + Send>(file: &mut F, len: usize) -> Option<(Atlas, Report)> {
    if !starts_like_ours(file)? {
        return None;
    }
    let atlas: Atlas = {
        let _guard = Reading {
            text_len: len,
            options: ReadOptions::default(),
        }
        .enter();
        Reader::new(file).read().ok()?
    };
    let (same, report) = beside(
        || {
            LAYOUTS
                .iter()
                .any(|&levels| is_text_of(file, &atlas, levels))
        },
        || validate_atlas(&atlas),
    );
    same.then_some((atlas, report))
}

/// Whether `file` starts as one of [`LAYOUTS`] does, so that most others are not read twice.
fn starts_like_ours(file: &mut (impl Read + Seek)) -> Option<bool> {
    let mut head = Vec::new();
    file.by_ref().take(12).read_to_end(&mut head).ok()?;
    file.rewind().ok()?;
    Some(head.starts_with(b"{\n \"schema\"") || head.starts_with(b"{\"schema\""))
}

/// Whether `file` is `atlas` written with `levels`, and space after it. This stops at the first
/// difference.
fn is_text_of(file: &mut (impl Read + Seek), atlas: &Atlas, levels: usize) -> bool {
    if file.rewind().is_err() {
        return false;
    }
    let mut input = Expect(BufReader::with_capacity(64 * 1024, file));
    json::write(&mut input, atlas, levels).is_ok()
        && (input.0.bytes()).all(|b| b.is_ok_and(|b| b" \n\t\r".contains(&b)))
}

/// Takes only the bytes that come next in the input.
struct Expect<R>(R);

impl<R: BufRead> Write for Expect<R> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let next = self.0.fill_buf()?;
        let len = next.len().min(bytes.len());
        if next[..len] != bytes[..len] || (len == 0 && !bytes.is_empty()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.0.consume(len);
        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{LAYOUTS, read_validated};
    use crate::{Atlas, json, validate};
    use serde_json::Value;
    use std::io::Cursor;

    fn fixture(name: &str) -> String {
        let path = format!("{}/../../fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).expect(&path)
    }

    /// Whether `text` is taken; if so, it has to give what reading it as a `Value` does.
    fn taken(text: &str) -> bool {
        let Some((atlas, report)) = read_validated(&mut Cursor::new(text), text.len()) else {
            return false;
        };
        let data: Value = serde_json::from_str(text).expect("JSON");
        assert_eq!(report, validate(&data));
        assert_eq!(atlas, serde_json::from_value(data).expect("records"));
        true
    }

    fn written(v: &impl serde::Serialize, levels: usize) -> String {
        let mut out = Vec::new();
        json::write(&mut out, v, levels).expect("written");
        String::from_utf8(out).expect("UTF-8")
    }

    #[test]
    fn fixtures_give_the_same_report() {
        let file: Value = serde_json::from_str(&fixture("validate/cases.json")).expect("cases");
        let cases = file["cases"].as_array().expect("cases");
        let mut typed = 0;
        for data in cases.iter().map(|c| &c["data"]) {
            // the fields of a case need not be in the order they are written in
            let atlas = serde_json::from_value::<Atlas>(data.clone()).ok();
            typed += usize::from(atlas.is_some());
            for levels in LAYOUTS {
                taken(&written(data, levels));
                assert!(atlas.iter().all(|atlas| taken(&written(atlas, levels))));
            }
        }
        assert!(typed > 40, "only {typed} cases read as typed records");
        for name in [
            "cpp-synth",
            "extract-chan",
            "extract-mini",
            "extract-svc",
            "statechart-strata",
            "strata",
            "synth-small",
        ] {
            let text = fixture(&format!("{name}/atlas-data.json"));
            taken(&text);
            let atlas = Atlas::from_json(&text).expect(name);
            for levels in LAYOUTS {
                assert!(taken(&written(&atlas, levels)), "{name}");
                assert!(taken(&(written(&atlas, levels) + "\n")), "{name}");
            }
        }
    }

    #[test]
    fn what_typed_records_do_not_show_is_left_to_the_value_reader() {
        let mut atlas = Atlas::from_json(&fixture("strata/atlas-data.json")).expect("atlas");
        let hashes = [("a", "1"), ("b", "2")].map(|(k, v)| (k.into(), v.into()));
        atlas.file_hashes = Some(hashes.into());
        let text = written(&atlas, 0);
        assert!(taken(&text));
        for (from, to) in [
            (r#""crates":"#, r#""noCode":null,"crates":"#),
            (r#""crates":"#, r#""noCode":false,"noCode":false,"crates":"#),
            (r#""crates":"#, r#""more":1,"crates":"#),
            (r#"{"a":"1","b":"2"}"#, r#"{"b":"2","a":"1"}"#),
            (r#"{"a":"1","b":"2"}"#, r#"{"a":"0","a":"1","b":"2"}"#),
            (r#"{"a":"1","b":"2"}"#, r#"{"a":"\u0031","b":"2"}"#),
            (r#"{"a":"1","b":"2"}"#, r#"{"a": "1","b":"2"}"#),
            (r#"{"a":"1","b":"2"}"#, r#"{"a":1,"b":"2"}"#),
            (r#""schema":"#, r#" "schema":"#),
        ] {
            let other = text.replacen(from, to, 1);
            assert_ne!(other, text);
            assert!(!taken(&other), "{to}");
        }
        assert!(!taken(&format!("{text}x")));
        assert!(!taken(&text[..text.len() - 1]));
        assert!(!taken(""));
    }
}
