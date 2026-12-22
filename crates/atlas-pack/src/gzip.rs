//! gzip with a fixed header (no file name, mtime 0) so the same data always packs to the same
//! bytes. The build script includes this file too: the engine it packs into the binary has the
//! bytes packing it at run time would give.

use deflate::Deflate;
use flate2::{Compress, Compression, Crc, FlushCompress, GzBuilder, Status};
use std::io::Write;

// The path is the same from the build script, which has this file as a module too.
#[path = "deflate.rs"]
mod deflate;

/// How hard gzip works. `repo-atlas pack` makes a file to keep and send, so it takes the
/// smallest; the desktop app packs each time it opens a file, so it takes the quickest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Smallest,
    Quickest,
}

pub(crate) fn gzip(bytes: &[u8], level: Level) -> Vec<u8> {
    let mut enc = GzBuilder::new()
        .mtime(0)
        .operating_system(3)
        .write(Vec::new(), level.compression());
    enc.write_all(bytes).expect("writing to memory");
    enc.finish().expect("writing to memory")
}

impl Level {
    fn compression(self) -> Compression {
        match self {
            Self::Smallest => Compression::best(),
            Self::Quickest => Compression::fast(),
        }
    }
}

/// Makes what [`gzip`] makes, from input that may come in parts and with one compressor for any
/// number of inputs.
pub(crate) struct Packer<'m> {
    deflate: Kind<'m>,
    header: [u8; 10],
    crc: Crc,
}

enum Kind<'m> {
    Smallest(Deflate<'m>),
    /// with the bytes made so far
    Quickest(Compress, Vec<u8>),
}

impl<'m> Packer<'m> {
    /// How much memory [`Self::new`] takes.
    pub(crate) fn memory(level: Level) -> usize {
        match level {
            Level::Smallest => Deflate::MEMORY,
            Level::Quickest => 0,
        }
    }

    /// `memory` is [`Self::memory`] bytes to work in, whatever is in them. `room` is how long the
    /// output may get before packing allocates.
    pub(crate) fn new(level: Level, memory: &'m mut [u8], room: usize) -> Self {
        let (hint, deflate) = match level {
            Level::Smallest => (2, Kind::Smallest(Deflate::new(memory, room))),
            Level::Quickest => {
                let deflate = Compress::new(level.compression(), false);
                (4, Kind::Quickest(deflate, Vec::with_capacity(room + STEP)))
            }
        };
        let mut packer = Self {
            deflate,
            header: [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, hint, 3],
            crc: Crc::new(),
        };
        packer.begin();
        packer
    }

    /// Room enough for `len` bytes packed, however badly they compress.
    pub(crate) fn bound(len: usize) -> usize {
        len + len / 8 + 256
    }

    /// `input` packed by itself.
    pub(crate) fn pack(&mut self, input: &[u8]) -> &[u8] {
        self.begin();
        self.add(input);
        self.end();
        self.packed()
    }

    /// Everything written since [`Self::new`], packed.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        self.end();
        std::mem::take(self.packed())
    }

    fn packed(&mut self) -> &mut Vec<u8> {
        match &mut self.deflate {
            Kind::Smallest(deflate) => deflate.out(),
            Kind::Quickest(_, packed) => packed,
        }
    }

    fn begin(&mut self) {
        self.crc.reset();
        let header = self.header;
        let packed = self.packed();
        packed.clear();
        packed.extend_from_slice(&header);
    }

    fn add(&mut self, mut input: &[u8]) {
        self.crc.update(input);
        match &mut self.deflate {
            Kind::Smallest(deflate) => deflate.write(input),
            Kind::Quickest(deflate, packed) => {
                while !input.is_empty() {
                    let (read, _) = step(deflate, input, packed, FlushCompress::None);
                    input = &input[read..];
                }
            }
        }
    }

    fn end(&mut self) {
        match &mut self.deflate {
            Kind::Smallest(deflate) => deflate.finish(),
            Kind::Quickest(deflate, packed) => {
                while step(deflate, &[], packed, FlushCompress::Finish).1 != Status::StreamEnd {}
                deflate.reset();
            }
        }
        let (sum, amount) = (self.crc.sum(), self.crc.amount());
        let packed = self.packed();
        packed.extend_from_slice(&sum.to_le_bytes());
        packed.extend_from_slice(&amount.to_le_bytes());
    }
}

impl Write for Packer<'_> {
    fn write(&mut self, input: &[u8]) -> std::io::Result<usize> {
        self.add(input);
        Ok(input.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// How much one step may write.
const STEP: usize = 32 * 1024;

/// Returns how much of `input` was read. A step writes as much as one of [`gzip`]'s encoder does:
/// the bytes [`Level::Quickest`] makes depend on where the steps end.
fn step(
    deflate: &mut Compress,
    input: &[u8],
    packed: &mut Vec<u8>,
    flush: FlushCompress,
) -> (usize, Status) {
    let (read, wrote) = (deflate.total_in(), packed.len());
    packed.resize(wrote + STEP, 0);
    let before = deflate.total_out();
    let status = deflate
        .compress(input, &mut packed[wrote..], flush)
        .expect("a valid deflate state");
    packed.truncate(wrote + (deflate.total_out() - before) as usize);
    ((deflate.total_in() - read) as usize, status)
}
