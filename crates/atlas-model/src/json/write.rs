//! Writes JSON with one space of indentation per level.

use super::{VECTORS, bits, is_special, plain_len, plain_len_after};
use serde::ser::{self, Serialize};
use std::fmt::Display;
use std::io::{self, Write};

/// What is written is collected up to about this many bytes.
const PIECE: usize = 32 * 1024;

/// The numbers below 100 with two digits each.
const PAIRS: [[u8; 2]; 100] = {
    let mut pairs = [[b'0'; 2]; 100];
    let mut n = 0;
    while n < 100 {
        pairs[n] = [b'0' + (n / 10) as u8, b'0' + (n % 10) as u8];
        n += 1;
    }
    pairs
};

/// The error of the output, or of a value that has no JSON.
#[derive(Debug)]
struct Failed(io::Error);

impl Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for Failed {}

impl ser::Error for Failed {
    fn custom<T: Display>(message: T) -> Self {
        Self(io::Error::other(message.to_string()))
    }
}

type Result<T> = std::result::Result<T, Failed>;

/// Writes `value` with every item of the outer `levels` lists and objects on a line of its own,
/// as serde_json's `PrettyFormatter` does, and what is inside of them compact. Returns how many
/// bytes between the tokens the compact form of the whole would not have. Enum variants with
/// fields and keys that are no strings, which the data files do not have, are errors.
pub fn write<T: Serialize + ?Sized>(
    out: &mut dyn Write,
    value: &T,
    levels: usize,
) -> io::Result<usize> {
    let mut writer = Writer {
        out,
        text: Vec::with_capacity(2 * PIECE),
        levels,
        depth: 0,
        space: 0,
    };
    value.serialize(&mut writer).map_err(|e| e.0)?;
    writer.out.write_all(&writer.text)?;
    Ok(writer.space)
}

struct Writer<'a> {
    out: &'a mut dyn Write,
    text: Vec<u8>,
    levels: usize,
    /// How many lists and objects are open.
    depth: usize,
    space: usize,
}

impl Writer<'_> {
    /// Starts a line, after a comma if one is due.
    #[inline]
    fn new_line(&mut self, comma: bool) {
        const AFTER_COMMA: &[u8; 16] = b",\n              ";
        const LINE: &[u8; 16] = b"\n               ";
        self.space += 1 + self.depth;
        let end = self.text.len() + usize::from(comma) + 1 + self.depth;
        // 16 bytes are copied faster than fewer.
        let line = if comma { AFTER_COMMA } else { LINE };
        self.text.extend_from_slice(line);
        if end <= self.text.len() {
            self.text.truncate(end);
        } else {
            self.text.resize(end, b' ');
        }
    }

    fn string(&mut self, text: &str) -> Result<()> {
        self.text.reserve(text.len() + 2);
        self.text.push(b'"');
        let mut rest = text.as_bytes();
        loop {
            let len = self.plain(rest);
            let Some(&special) = rest.get(len) else { break };
            self.escape(special)?;
            rest = &rest[len + 1..];
        }
        self.text.push(b'"');
        Ok(())
    }

    /// Writes what `text` starts with that stands in a string as it is, and returns its length.
    #[inline]
    fn plain(&mut self, text: &[u8]) -> usize {
        let len = match text.first_chunk::<16>() {
            Some(block) if VECTORS => match bits(block, is_special) {
                0 => plain_len_after(text, 16),
                // Between two escapes of a body there is often less than a block, and 16 bytes are
                // copied faster than fewer.
                special => {
                    let len = special.trailing_zeros() as usize;
                    let end = self.text.len() + len;
                    self.text.extend_from_slice(block);
                    self.text.truncate(end);
                    return len;
                }
            },
            _ => plain_len(text),
        };
        self.text.extend_from_slice(&text[..len]);
        len
    }

    #[inline]
    fn escape(&mut self, special: u8) -> Result<()> {
        let short = match special {
            b'\n' => b'n',
            b'\t' => b't',
            b'\r' => b'r',
            0x08 => b'b',
            0x0c => b'f',
            b'"' | b'\\' => special,
            _ => return write!(self.text, "\\u{special:04x}").map_err(Failed),
        };
        self.text.extend_from_slice(&[b'\\', short]);
        Ok(())
    }

    fn whole(&mut self, mut n: u64) -> Result<()> {
        if n < 10 {
            self.text.push(b'0' + n as u8);
            return Ok(());
        }
        // the digits end at 20; what is after them is there for the copy
        let mut digits = [0; 40];
        let mut at = 20;
        while n >= 10 {
            at -= 2;
            digits[at..at + 2].copy_from_slice(&PAIRS[(n % 100) as usize]);
            n /= 100;
        }
        if n > 0 {
            at -= 1;
            digits[at] = b'0' + n as u8;
        }
        let end = self.text.len() + 20 - at;
        self.text.extend_from_slice(&digits[at..][..20]);
        self.text.truncate(end);
        Ok(())
    }

    fn signed(&mut self, n: i64) -> Result<()> {
        if n < 0 {
            self.text.push(b'-');
        }
        self.whole(n.unsigned_abs())
    }

    fn word(&mut self, word: &str) -> Result<()> {
        self.text.extend_from_slice(word.as_bytes());
        Ok(())
    }

    /// A number that serde_json formats.
    fn float(&mut self, n: impl Serialize) -> Result<()> {
        serde_json::to_writer(&mut self.text, &n).map_err(|e| Failed(e.into()))
    }
}

/// A list or an object that is being written, and the byte that closes it.
struct Open<'w, 'a> {
    writer: &'w mut Writer<'a>,
    empty: bool,
    close: u8,
}

impl<'w, 'a> Open<'w, 'a> {
    #[inline]
    fn new(writer: &'w mut Writer<'a>, open: u8, close: u8) -> Self {
        writer.text.push(open);
        writer.depth += 1;
        Self {
            writer,
            empty: true,
            close,
        }
    }

    /// Everything up to the start of the next item.
    #[inline]
    fn item(&mut self) -> Result<()> {
        let w = &mut *self.writer;
        if w.text.len() >= PIECE {
            w.out.write_all(&w.text).map_err(Failed)?;
            w.text.clear();
        }
        let comma = !std::mem::take(&mut self.empty);
        if w.depth <= w.levels {
            w.new_line(comma);
        } else if comma {
            w.text.push(b',');
        }
        Ok(())
    }

    #[inline]
    fn colon(&mut self) {
        let w = &mut *self.writer;
        if w.depth <= w.levels {
            w.space += 1;
            w.text.extend_from_slice(b": ");
        } else {
            w.text.push(b':');
        }
    }

    /// The start of a field, whose name comes from the source and has nothing to escape. Where this
    /// is inlined the length of the name is known, and copying it takes no call.
    #[inline(always)]
    fn name(&mut self, name: &'static str) -> Result<()> {
        debug_assert_eq!(plain_len(name.as_bytes()), name.len(), "{name}");
        self.item()?;
        self.writer.text.push(b'"');
        self.writer.text.extend_from_slice(name.as_bytes());
        self.writer.text.push(b'"');
        self.colon();
        Ok(())
    }

    fn close(self) -> Result<()> {
        let w = self.writer;
        w.depth -= 1;
        if !self.empty && w.depth < w.levels {
            w.new_line(false);
        }
        w.text.push(self.close);
        Ok(())
    }
}

macro_rules! scalars {
    ($($name:ident($($arg:ident: $type:ty),*) => $write:ident($($what:expr)?);)*) => {$(
        fn $name(self, $($arg: $type),*) -> Result<()> {
            self.$write($($what)?)
        }
    )*};
}

impl<'w, 'a> ser::Serializer for &'w mut Writer<'a> {
    type Ok = ();
    type Error = Failed;
    type SerializeSeq = Open<'w, 'a>;
    type SerializeTuple = Open<'w, 'a>;
    type SerializeTupleStruct = Open<'w, 'a>;
    type SerializeTupleVariant = ser::Impossible<(), Failed>;
    type SerializeMap = Open<'w, 'a>;
    type SerializeStruct = Open<'w, 'a>;
    type SerializeStructVariant = ser::Impossible<(), Failed>;

    scalars! {
        serialize_bool(v: bool) => word(if v { "true" } else { "false" });
        serialize_i8(v: i8) => signed(v.into());
        serialize_i16(v: i16) => signed(v.into());
        serialize_i32(v: i32) => signed(v.into());
        serialize_i64(v: i64) => signed(v);
        serialize_u8(v: u8) => whole(v.into());
        serialize_u16(v: u16) => whole(v.into());
        serialize_u32(v: u32) => whole(v.into());
        serialize_u64(v: u64) => whole(v);
        serialize_f32(v: f32) => float(v);
        serialize_f64(v: f64) => float(v);
        serialize_char(v: char) => string(v.encode_utf8(&mut [0; 4]));
        serialize_str(v: &str) => string(v);
        serialize_bytes(v: &[u8]) => collect_seq(v);
        serialize_none() => word("null");
        serialize_unit() => word("null");
        serialize_unit_struct(_name: &str) => word("null");
        serialize_unit_variant(_name: &str, _index: u32, variant: &str) => string(variant);
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<()> {
        v.serialize(self)
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &str, v: &T) -> Result<()> {
        v.serialize(self)
    }
    fn serialize_newtype_variant<T>(self, _: &str, _: u32, name: &str, _: &T) -> Result<()>
    where
        T: Serialize + ?Sized,
    {
        Err(variant(name))
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Open<'w, 'a>> {
        Ok(Open::new(self, b'[', b']'))
    }
    fn serialize_tuple(self, _: usize) -> Result<Open<'w, 'a>> {
        self.serialize_seq(None)
    }
    fn serialize_tuple_struct(self, _: &str, _: usize) -> Result<Open<'w, 'a>> {
        self.serialize_seq(None)
    }
    fn serialize_tuple_variant(
        self,
        _: &str,
        _: u32,
        name: &str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant> {
        Err(variant(name))
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Open<'w, 'a>> {
        Ok(Open::new(self, b'{', b'}'))
    }
    fn serialize_struct(self, _: &str, _: usize) -> Result<Open<'w, 'a>> {
        self.serialize_map(None)
    }
    fn serialize_struct_variant(
        self,
        _: &str,
        _: u32,
        name: &str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant> {
        Err(variant(name))
    }
}

fn variant(name: &str) -> Failed {
    ser::Error::custom(format_args!("the variant {name} has fields"))
}

impl ser::SerializeMap for Open<'_, '_> {
    type Ok = ();
    type Error = Failed;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<()> {
        self.item()?;
        let start = self.writer.text.len();
        key.serialize(&mut *self.writer)?;
        if self.writer.text[start] != b'"' {
            return Err(ser::Error::custom("key must be a string"));
        }
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.colon();
        value.serialize(&mut *self.writer)
    }

    fn end(self) -> Result<()> {
        self.close()
    }
}

/// The items of a list and the fields of a struct, under the names serde has for them.
macro_rules! items {
    ($($of:ident $write:ident($($name:ident)?);)*) => {$(
        impl ser::$of for Open<'_, '_> {
            type Ok = ();
            type Error = Failed;

            #[inline(always)]
            fn $write<T: Serialize + ?Sized>(
                &mut self,
                $($name: &'static str,)?
                value: &T,
            ) -> Result<()> {
                items!(@start self $($name)?);
                value.serialize(&mut *self.writer)
            }

            fn end(self) -> Result<()> {
                self.close()
            }
        }
    )*};
    (@start $open:ident) => { $open.item()? };
    (@start $open:ident $name:ident) => { $open.name($name)? };
}

items! {
    SerializeSeq serialize_element();
    SerializeTuple serialize_element();
    SerializeTupleStruct serialize_field();
    SerializeStruct serialize_field(name);
}
