//! Packs the viewer's engine ahead of time: it is the same in every page, and packing it was a
//! quarter of the work of `repo-atlas pack`.

use std::path::Path;

#[path = "src/gzip.rs"]
#[allow(dead_code)]
mod gzip;

/// from the package's folder, where cargo runs this
const WASM: &str = "../../viewer/dist/atlas.wasm";

fn main() {
    for p in ["build.rs", "src/gzip.rs", "src/deflate.rs", WASM] {
        println!("cargo:rerun-if-changed={p}");
    }
    let bytes = std::fs::read(WASM).unwrap_or_else(|e| panic!("{WASM}: {e}"));
    let gz = gzip::gzip(&bytes, gzip::Level::Smallest);
    let out = std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR");
    std::fs::write(Path::new(&out).join("atlas.wasm.gz"), gz).expect("writing to OUT_DIR");
}
