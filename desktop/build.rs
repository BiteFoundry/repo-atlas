use std::hash::{DefaultHasher, Hasher};
use std::path::Path;

fn main() {
    // the viewer built into the page, for the page cache's key (see `cache` in main.rs)
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut h = DefaultHasher::new();
    for p in [
        "viewer/template.html",
        "viewer/dist/engine.js",
        "viewer/dist/app.js",
        "viewer/dist/atlas.wasm",
        "vendor/fonts/JetBrainsMono-latin.woff2",
        "crates/atlas-pack/build.rs",
        "crates/atlas-pack/src/lib.rs",
        "crates/atlas-pack/src/gzip.rs",
        "crates/atlas-pack/src/deflate.rs",
    ] {
        let path = root.join(p);
        println!("cargo:rerun-if-changed={}", path.display());
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        h.write(p.as_bytes());
        h.write_usize(bytes.len());
        h.write(&bytes);
    }
    println!("cargo:rustc-env=ATLAS_VIEWER_HASH={:016x}", h.finish());
    tauri_build::build();
}
