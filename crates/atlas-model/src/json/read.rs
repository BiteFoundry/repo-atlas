//! Reads the records from JSON text that comes in pieces, so that a file need not be in memory as
//! a whole.
//!
//! This is not a general JSON reader. It takes what the records are written with (objects, lists,
//! strings, whole numbers, booleans and null) and refuses everything else without saying why. What
//! it refuses goes to serde_json, whose value or error is then the answer; what it takes, it has to
//! read as serde_json does.

use super::{common_len, plain_len};
use serde::de::{self, DeserializeSeed, IntoDeserializer, Visitor};
use std::io::Read;

/// The text has to be read with serde_json.
#[derive(Debug)]
pub(crate) struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not read here")
    }
}

impl std::error::Error for Refused {}

impl de::Error for Refused {
    fn custom<T: std::fmt::Display>(_: T) -> Self {
        Self
    }
}

type Result<T> = std::result::Result<T, Refused>;

/// The name of a newtype around a string that is only checked. Its visitor gets an empty string.
pub(crate) const SKIPPED: &str = "repo-atlas skipped string";

/// Bytes added to the text in memory at a time.
const PIECE: usize = 32 * 1024;

pub(crate) struct Reader<'a> {
    input: &'a mut dyn Read,
    /// What came from `input` last. The first `held` bytes are the start of a character.
    bytes: Vec<u8>,
    held: usize,
    /// The text in memory: read up to `at`, which is on a character boundary.
    text: String,
    at: usize,
    /// The last string that had escapes, without them.
    plain: String,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(input: &'a mut dyn Read) -> Self {
        Self {
            input,
            bytes: vec![0; PIECE],
            held: 0,
            text: String::with_capacity(2 * PIECE),
            at: 0,
            plain: String::new(),
        }
    }

    /// The one value of the text.
    pub(crate) fn read<T: de::DeserializeOwned>(mut self) -> Result<T> {
        let value = T::deserialize(&mut self)?;
        match self.after_space()? {
            None => Ok(value),
            Some(_) => Err(Refused),
        }
    }

    /// Drops the text before `at` and adds the next piece; false at the end of the text.
    #[inline(never)]
    fn more(&mut self) -> Result<bool> {
        self.text.drain(..self.at);
        self.at = 0;
        let got = (self.input.read(&mut self.bytes[self.held..])).map_err(|_| Refused)?;
        let bytes = &self.bytes[..self.held + got];
        let piece = match std::str::from_utf8(bytes) {
            // The end of the last character comes with the next piece.
            Err(e) if got > 0 && e.error_len().is_none() => {
                std::str::from_utf8(&bytes[..e.valid_up_to()])
            }
            whole => whole,
        };
        let piece = piece.map_err(|_| Refused)?;
        self.text.push_str(piece);
        let (from, to) = (piece.len(), bytes.len());
        self.bytes.copy_within(from..to, 0);
        self.held = to - from;
        Ok(got > 0)
    }

    /// Gets `len` bytes after `at` into memory, or all there are.
    fn need(&mut self, len: usize) -> Result<()> {
        while self.text.len() - self.at < len && self.more()? {}
        Ok(())
    }

    /// Goes to the next byte that is no space and looks at it.
    #[inline]
    fn after_space(&mut self) -> Result<Option<u8>> {
        match self.text.as_bytes().get(self.at) {
            Some(&b) if b > b' ' => Ok(Some(b)),
            _ => self.skip_space(),
        }
    }

    fn skip_space(&mut self) -> Result<Option<u8>> {
        loop {
            while let Some(&b) = self.text.as_bytes().get(self.at) {
                if !matches!(b, b' ' | b'\n' | b'\t' | b'\r') {
                    return Ok(Some(b));
                }
                self.at += 1;
            }
            if !self.more()? {
                return Ok(None);
            }
        }
    }

    #[inline]
    fn peek(&mut self) -> Result<u8> {
        self.after_space()?.ok_or(Refused)
    }

    #[inline]
    fn expect(&mut self, byte: u8) -> Result<()> {
        if self.peek()? != byte {
            return Err(Refused);
        }
        self.at += 1;
        Ok(())
    }

    /// Goes to the next item before `close`; false when there is none. After a comma there has to
    /// be one: `close` is not the start of any value.
    #[inline]
    fn item(&mut self, first: &mut bool, close: u8) -> Result<bool> {
        let b = self.peek()?;
        if b == close {
            return Ok(false);
        }
        if !std::mem::take(first) {
            if b != b',' {
                return Err(Refused);
            }
            self.at += 1;
        }
        Ok(true)
    }

    fn literal(&mut self, word: &str) -> Result<()> {
        self.need(word.len())?;
        if !self.text[self.at..].starts_with(word) {
            return Err(Refused);
        }
        self.at += word.len();
        Ok(())
    }

    /// A whole number without a sign.
    #[inline]
    fn number(&mut self) -> Result<u64> {
        self.peek()?;
        let bytes = &self.text.as_bytes()[self.at..];
        let mut n = 0;
        // 18 digits and what ends them: a `u64` holds any 19
        for (len, &b) in bytes.iter().take(19).enumerate() {
            let digit = b.wrapping_sub(b'0');
            if digit < 10 {
                n = n * 10 + u64::from(digit);
                continue;
            }
            if len == 0 || (bytes[0] == b'0' && len > 1) || matches!(b, b'.' | b'e' | b'E') {
                return Err(Refused);
            }
            self.at += len;
            return Ok(n);
        }
        self.longer_number()
    }

    /// [`Self::number`] when it has more digits or goes on after the text in memory.
    #[cold]
    fn longer_number(&mut self) -> Result<u64> {
        let first = self.peek()?;
        let (mut n, mut digits) = (0u64, 0);
        loop {
            match self.text.as_bytes().get(self.at).copied() {
                Some(b) if b.is_ascii_digit() => {
                    let digit = u64::from(b - b'0');
                    let more = n.checked_mul(10).and_then(|n| n.checked_add(digit));
                    n = more.ok_or(Refused)?;
                    digits += 1;
                    self.at += 1;
                }
                None if self.more()? => {}
                Some(b'.' | b'e' | b'E') => return Err(Refused),
                _ => break,
            }
        }
        if digits == 0 || (first == b'0' && digits > 1) {
            return Err(Refused);
        }
        Ok(n)
    }

    /// The length of the text from `at` up to the next quote or backslash, and which it is.
    #[inline(always)]
    fn run(&mut self) -> Result<(usize, u8)> {
        let bytes = &self.text.as_bytes()[self.at..];
        let len = plain_len(bytes);
        match bytes.get(len) {
            Some(&b @ (b'"' | b'\\')) => Ok((len, b)),
            _ => self.longer_run(len),
        }
    }

    /// [`Self::run`] when it goes on after the first `len` bytes, which end the text in memory.
    #[cold]
    fn longer_run(&mut self, mut len: usize) -> Result<(usize, u8)> {
        while self.text.len() == self.at + len {
            if !self.more()? {
                return Err(Refused);
            }
            len += plain_len(&self.text.as_bytes()[self.at + len..]);
        }
        match self.text.as_bytes()[self.at + len] {
            b @ (b'"' | b'\\') => Ok((len, b)),
            _ => Err(Refused),
        }
    }

    /// The string whose opening quote was read.
    #[inline]
    fn string(&mut self) -> Result<&str> {
        let (len, stop) = self.run()?;
        if stop == b'\\' {
            return self.escaped_string();
        }
        let start = self.at;
        self.at += len + 1;
        Ok(&self.text[start..start + len])
    }

    /// [`Self::string`] with escapes.
    fn escaped_string(&mut self) -> Result<&str> {
        self.plain.clear();
        loop {
            let (len, stop) = self.run()?;
            self.plain.push_str(&self.text[self.at..self.at + len]);
            self.at += len;
            if stop == b'"' {
                self.at += 1;
                return Ok(&self.plain);
            }
            let c = self.escape()?;
            self.plain.push(c);
        }
    }

    /// Goes on after the string whose opening quote was read.
    fn skip_string(&mut self) -> Result<()> {
        loop {
            let (len, stop) = self.run()?;
            self.at += len;
            if stop == b'"' {
                self.at += 1;
                return Ok(());
            }
            self.escape()?;
            // A string with one escape mostly has more of them.
            let common = common_len(&self.text.as_bytes()[self.at..]);
            self.at = self.text.floor_char_boundary(self.at + common);
        }
    }

    /// Goes on after the next value, of any type with at most `depth` levels in it.
    fn skip_value(&mut self, depth: usize) -> Result<()> {
        let (open, close) = match self.peek()? {
            b'"' => {
                self.at += 1;
                return self.skip_string();
            }
            b'{' => (b'{', b'}'),
            b'[' => (b'[', b']'),
            b't' => return self.literal("true"),
            b'f' => return self.literal("false"),
            b'n' => return self.literal("null"),
            _ => return self.number().map(drop),
        };
        let depth = depth.checked_sub(1).ok_or(Refused)?;
        self.at += 1;
        let mut first = true;
        while self.item(&mut first, close)? {
            if open == b'{' {
                self.expect(b'"')?;
                self.skip_string()?;
                self.expect(b':')?;
            }
            self.skip_value(depth)?;
        }
        self.expect(close)
    }

    /// The character the escape at `at` stands for.
    #[inline]
    fn escape(&mut self) -> Result<char> {
        self.need(2)?;
        let c = match self.text.as_bytes().get(self.at + 1) {
            Some(b'n') => '\n',
            Some(b'"') => '"',
            Some(b'\\') => '\\',
            Some(b't') => '\t',
            Some(b'r') => '\r',
            Some(b'/') => '/',
            Some(b'b') => '\u{8}',
            Some(b'f') => '\u{c}',
            Some(b'u') => return self.numbered_escape(),
            _ => return Err(Refused),
        };
        self.at += 2;
        Ok(c)
    }

    /// `\u00e9`, or two of them for a character that UTF-16 writes as a surrogate pair.
    #[cold]
    fn numbered_escape(&mut self) -> Result<char> {
        self.need(12)?;
        for len in [6, 12] {
            if let Some(escape) = self.text.get(self.at..self.at + len)
                && let Ok(c) = serde_json::from_str(&format!("\"{escape}\""))
            {
                self.at += len;
                return Ok(c);
            }
        }
        Err(Refused)
    }
}

impl<'de> de::Deserializer<'de> for &mut Reader<'_> {
    type Error = Refused;

    /// The type that is read takes the kind of value that is there, or refuses it.
    #[inline]
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.peek()? {
            b'"' => {
                self.at += 1;
                visitor.visit_str(self.string()?)
            }
            b'{' => {
                self.at += 1;
                let value = visitor.visit_map(Items(self, true))?;
                self.expect(b'}')?;
                Ok(value)
            }
            b'[' => {
                self.at += 1;
                let value = visitor.visit_seq(Items(self, true))?;
                self.expect(b']')?;
                Ok(value)
            }
            b't' => self.literal("true").and(visitor.visit_bool(true)),
            b'f' => self.literal("false").and(visitor.visit_bool(false)),
            _ => visitor.visit_u64(self.number()?),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        if self.peek()? == b'n' {
            self.literal("null")?;
            return visitor.visit_none();
        }
        visitor.visit_some(self)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &str,
        visitor: V,
    ) -> Result<V::Value> {
        if name == SKIPPED {
            self.expect(b'"')?;
            self.skip_string()?;
            return visitor.visit_str("");
        }
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        self.expect(b'"')?;
        visitor.visit_enum(self.string()?.into_deserializer())
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.expect(b'"')?;
        let (len, stop) = self.run()?;
        if stop == b'\\' {
            return visitor.visit_str(self.escaped_string()?);
        }
        self.at += len + 1;
        visitor.visit_bytes(&self.text.as_bytes()[self.at - len - 1..][..len])
    }

    /// Skips an opaque JSON value with bounded nesting depth so deeply nested input cannot blow
    /// the stack (`refs` and `tests` use schema-validating skip visitors instead).
    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.skip_value(16)?;
        visitor.visit_unit()
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit
        unit_struct seq tuple tuple_struct map struct
    }
}

/// The items of the list or object that was opened last, and whether the first is still to come.
struct Items<'r, 'a>(&'r mut Reader<'a>, bool);

impl<'de> de::SeqAccess<'de> for Items<'_, '_> {
    type Error = Refused;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        if !self.0.item(&mut self.1, b']')? {
            return Ok(None);
        }
        seed.deserialize(&mut *self.0).map(Some)
    }
}

impl<'de> de::MapAccess<'de> for Items<'_, '_> {
    type Error = Refused;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>> {
        if !self.0.item(&mut self.1, b'}')? {
            return Ok(None);
        }
        // whatever type the key is read as, it is written as a string
        if self.0.peek()? != b'"' {
            return Err(Refused);
        }
        seed.deserialize(&mut *self.0).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value> {
        self.0.expect(b':')?;
        seed.deserialize(&mut *self.0)
    }
}
