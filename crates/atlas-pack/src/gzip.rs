//! gzip with a fixed header (no file name, mtime 0) so the same data always packs to the same
//! bytes. The build script includes this file too: the engine it packs into the binary has the
//! bytes packing it at run time would give.

use flate2::write::GzEncoder;
use flate2::{Compress, Compression, Crc, FlushCompress, GzBuilder, Status};
use std::io::Write;

/// How hard gzip works. `repo-atlas pack` makes a file to keep and send, so it takes the
/// smallest; the desktop app packs each time it opens a file, so it takes the quickest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Smallest,
    Quickest,
}

pub(crate) fn gzip(bytes: &[u8], level: Level) -> Vec<u8> {
    let mut enc = gzip_writer(level, Vec::new());
    enc.write_all(bytes).expect("writing to memory");
    enc.finish().expect("writing to memory")
}

/// The encoder [`gzip`] writes into, for input that comes in parts. It appends to `out`.
pub(crate) fn gzip_writer(level: Level, out: Vec<u8>) -> GzEncoder<Vec<u8>> {
    GzBuilder::new()
        .mtime(0)
        .operating_system(3)
        .write(out, level.compression())
}

impl Level {
    fn compression(self) -> Compression {
        match self {
            Self::Smallest => Compression::best(),
            Self::Quickest => Compression::fast(),
        }
    }
}

/// Makes what [`gzip`] makes, but into memory it is given and with one compressor for any number
/// of inputs: after [`Packer::new`] it does not allocate.
pub(crate) struct Packer {
    deflate: Compress,
    header: [u8; 10],
}

impl Packer {
    pub(crate) fn new(level: Level) -> Self {
        let hint = match level {
            Level::Smallest => 2,
            Level::Quickest => 4,
        };
        Self {
            deflate: Compress::new(level.compression(), false),
            header: [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, hint, 3],
        }
    }

    /// Room enough for `len` bytes packed, however badly they compress.
    pub(crate) fn bound(len: usize) -> usize {
        len + len / 8 + 256
    }

    /// Packs `input` into `out`, which has [`Self::bound`] of its length. Returns how much of
    /// `out` is used.
    pub(crate) fn pack(&mut self, mut input: &[u8], out: &mut [u8]) -> usize {
        let (header, body) = out.split_at_mut(self.header.len());
        header.copy_from_slice(&self.header);
        let mut crc = Crc::new();
        crc.update(input);
        self.deflate.reset();
        while !input.is_empty() {
            let (read, _) = self.step(input, body, FlushCompress::None);
            input = &input[read..];
        }
        while self.step(&[], body, FlushCompress::Finish).1 != Status::StreamEnd {}
        let end = self.written();
        body[end..end + 4].copy_from_slice(&crc.sum().to_le_bytes());
        body[end + 4..end + 8].copy_from_slice(&crc.amount().to_le_bytes());
        header.len() + end + 8
    }

    fn written(&self) -> usize {
        self.deflate.total_out() as usize
    }

    /// Returns how much of `input` was read. A step writes as much as one of [`GzEncoder`] does:
    /// the bytes [`Level::Quickest`] makes depend on where the steps end.
    fn step(&mut self, input: &[u8], body: &mut [u8], flush: FlushCompress) -> (usize, Status) {
        let (read, wrote) = (self.deflate.total_in(), self.written());
        let end = body.len().min(wrote + 32 * 1024);
        let status = self
            .deflate
            .compress(input, &mut body[wrote..end], flush)
            .expect("a valid deflate state");
        let read = (self.deflate.total_in() - read) as usize;
        assert!(
            read > 0 || self.written() > wrote || status == Status::StreamEnd,
            "no room for the packed bytes"
        );
        (read, status)
    }
}
