//! gzip with a fixed header (no file name, mtime 0) so the same data always packs to the same
//! bytes. The build script includes this file too: the engine it packs into the binary has the
//! bytes packing it at run time would give.

use flate2::write::GzEncoder;
use flate2::{Compression, GzBuilder};
use std::io::Write;

/// How hard gzip works. `repo-atlas pack` makes a file to keep and send, so it takes the
/// smallest; the desktop app packs each time it opens a file, so it takes the quickest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Smallest,
    Quickest,
}

pub(crate) fn gzip(bytes: &[u8], level: Level) -> Vec<u8> {
    let mut enc = gzip_writer(level);
    enc.write_all(bytes).expect("writing to memory");
    enc.finish().expect("writing to memory")
}

/// The encoder [`gzip`] writes into, for input that comes in parts.
pub(crate) fn gzip_writer(level: Level) -> GzEncoder<Vec<u8>> {
    let level = match level {
        Level::Smallest => Compression::best(),
        Level::Quickest => Compression::fast(),
    };
    GzBuilder::new()
        .mtime(0)
        .operating_system(3)
        .write(Vec::new(), level)
}
