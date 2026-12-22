use super::{VECTORS, common_len, plain_len, read::Reader, write};
use crate::schema::{Atlas, CallSite, EdgeKind, SkipStr};
use pretty_assertions::assert_eq;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::io::Read;

const FIXTURE: &str = include_str!("../../../../fixtures/strata/atlas-data.json");

/// Gives at most so many bytes at a time.
struct Slowly<'a>(&'a [u8], usize);

impl Read for Slowly<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.1.min(buf.len());
        self.0.read(&mut buf[..n])
    }
}

fn read<T: DeserializeOwned>(text: &[u8], step: usize) -> Option<T> {
    Reader::new(&mut Slowly(text, step)).read().ok()
}

/// One of each thing the records are written with.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    name: String,
    kind: EdgeKind,
    sites: Option<Vec<CallSite>>,
    flag: Option<bool>,
    count: Option<u64>,
    by_name: BTreeMap<String, Vec<u8>>,
}

const RECORD: &str = "{\"name\": \"a\\n\\u00e9\\ud83d\\ude00 한\", \"kind\":\"dyn\",\n\
    \"sites\":[{\"line\":10,\"cond\":\"[x \\\\ \\\"y\\\"]\"} , {\"line\":0,\"col\":null}],\
    \"flag\":true, \"count\":18446744073709551615,\t\"by_name\":{\"\":[],\"k\\t\":[1,255]}}\r\n";

#[test]
fn plain_len_stops_at_the_first_special_byte() {
    for len in 0..60 {
        for at in 0..len {
            for (b, stops) in (0..=255u8).map(|b| (b, b < 0x20 || b == b'"' || b == b'\\')) {
                // what comes after the first one does not matter
                let mut text = vec![0xed; len];
                text[at] = b;
                assert_eq!(plain_len(&text), if stops { at } else { len });
                text[at + 1..].fill(b'"');
                assert_eq!(plain_len(&text), if stops { at } else { at + 1 });
            }
        }
    }
}

/// Bodies with `piece` at every place of the first blocks, after an escape and before one.
fn bodies(piece: &str) -> impl Iterator<Item = String> {
    (0..40).flat_map(move |at| {
        let fill = |c: &str| c.repeat(at);
        [fill("a"), fill("\\n"), fill("한"), fill("\\\"") + "b"]
            .map(|before| format!("\\t{before}{piece}{}", " fn\\n".repeat(9)))
    })
}

#[test]
fn common_len_ends_at_the_start_of_what_is_not_common() {
    for piece in [
        "\"", "\\\\", "\\u00e9", "\\/", "\\x", "\\\n", "\n", "\u{1f}",
    ] {
        for body in bodies(piece) {
            let at = body.len() - 9 * 5 - piece.len();
            let want = if VECTORS { at } else { 0 };
            assert_eq!(common_len(body.as_bytes()), want, "{body:?}");
        }
    }
    for body in bodies("") {
        for end in 0..=body.len() {
            let got = common_len(&body.as_bytes()[..end]);
            // an escape is either passed as a whole or not at all
            let slashes = body.as_bytes()[..got].iter().rev();
            let open = slashes.take_while(|&&b| b == b'\\').count() % 2 == 1;
            assert!(got <= end && !open, "{body:?} {end}: {got}");
        }
    }
}

#[test]
fn a_skipped_string_is_checked_as_one_that_is_kept() {
    let pieces = [
        "",
        "\"",
        "\\\\",
        "\\\\\\\"",
        "\\u00e9",
        "\\ud83d\\ude00",
        "\\ud83d",
        "\\/",
        "\\x",
        "\\\n",
        "\n",
        "\t",
        "\u{1f}",
        "\u{7f}",
        "é",
        "😀",
    ];
    let mut taken = 0;
    for piece in pieces {
        for body in bodies(piece) {
            // what follows shows where the string ended
            let text = format!("[\"{body}\",7]");
            let want = serde_json::from_str::<(String, u8)>(&text).is_ok();
            taken += usize::from(want);
            for step in [1, 7, usize::MAX] {
                let kept = read::<(String, u8)>(text.as_bytes(), step).is_some();
                let skipped = read::<(SkipStr, u8)>(text.as_bytes(), step).is_some();
                assert_eq!((kept, skipped), (want, want), "{text:?} {step}");
            }
        }
    }
    assert!(taken > 0);
}

#[test]
fn a_text_in_pieces_of_any_size_is_read_as_serde_json_reads_it() {
    let want: Record = serde_json::from_str(RECORD).unwrap();
    for step in 1..=RECORD.len() {
        let got = read(RECORD.as_bytes(), step);
        assert_eq!(got.as_ref(), Some(&want), "{step}");
    }
    let want: Atlas = serde_json::from_str(FIXTURE).unwrap();
    for step in [1, 777, usize::MAX] {
        assert!(read(FIXTURE.as_bytes(), step).as_ref() == Some(&want));
    }
}

/// The reader may refuse more than serde_json does, but never take what that refuses or read it as
/// something else: every byte of a record is left out, doubled and replaced.
#[test]
fn what_is_read_is_what_serde_json_reads() {
    let mut taken = 0;
    let mut check = |parts: [&[u8]; 3]| {
        let text = parts.concat();
        if let Some(got) = read::<Record>(&text, usize::MAX) {
            let want = serde_json::from_slice::<Record>(&text).ok();
            assert_eq!(Some(got), want, "{}", String::from_utf8_lossy(&text));
            taken += 1;
        }
    };
    let text = RECORD.as_bytes();
    for at in 0..text.len() {
        let (before, after) = (&text[..at], &text[at + 1..]);
        check([before, b"", b""]);
        check([before, b"", after]);
        check([before, &[text[at]; 2], after]);
        for new in b" \n\"\\,:[]{}0129-.eEntuxdD/\x00\x1f\x7f\x80\xff" {
            check([before, &[*new], after]);
        }
    }
    assert!(taken > 500, "{taken}");
    for escape in [
        "\\ud800",
        "\\ud800\\u0041",
        "\\udc00\\ud800",
        "\\u00g0",
        "\\u12",
    ] {
        assert!(read::<String>(format!("\"{escape}\"").as_bytes(), 1).is_none());
    }
    // a character that is not whole at the end
    assert!(read::<u32>(b"1 \xed\x95", 1).is_none());
}

#[test]
fn the_writer_gives_the_bytes_of_serde_json() {
    fn check(value: &impl Serialize) {
        let mut pretty = Vec::new();
        let format = serde_json::ser::PrettyFormatter::with_indent(b" ");
        let mut to = serde_json::Serializer::with_formatter(&mut pretty, format);
        value.serialize(&mut to).unwrap();
        let compact = serde_json::to_vec(value).unwrap();
        for (levels, want) in [(usize::MAX, &pretty), (0, &compact)] {
            let mut out = Vec::new();
            let space = write(&mut out, value, levels).unwrap();
            assert_eq!(std::str::from_utf8(&out), std::str::from_utf8(want));
            assert_eq!(space, want.len() - compact.len());
        }
    }
    let texts: Vec<String> = (0..0x90).map(|c| format!("a{}한", char::from(c))).collect();
    let deep = format!("{}1,{{}}{}", "[".repeat(40), "]".repeat(40));
    check(&(
        (texts, "", '"', EdgeKind::Dyn, [false, true]),
        (
            [0, 10, u64::MAX],
            [i64::MIN, -1, 7],
            0.1f32,
            [1e300, f64::NAN],
        ),
        serde_json::from_str::<serde_json::Value>(&deep).unwrap(),
        serde_json::json!({"a": [{}, [], {"b\n": [1, {"c": null}]}]}),
    ));
    check(&serde_json::from_str::<Atlas>(FIXTURE).unwrap());

    let mut out = Vec::new();
    let value = serde_json::json!({"a": [{"b": [1, 2]}, []], "c": {}});
    assert_eq!(write(&mut out, &value, 2).unwrap(), 15);
    let want = "{\n \"a\": [\n  {\"b\":[1,2]},\n  []\n ],\n \"c\": {}\n}";
    assert_eq!(String::from_utf8(out).unwrap(), want);
    assert!(write(&mut Vec::new(), &BTreeMap::from([(1, 1)]), 0).is_err());
    assert!(write(&mut &mut [0; 8][..], "longer than that", 0).is_err());
}
