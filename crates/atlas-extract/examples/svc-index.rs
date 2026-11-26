//! Regenerates fixtures/extract-svc/{index.scip, workspace.json, atlas-data.json}.
//!
//!     cargo run -p atlas-extract --example svc-index
//!
//! Needs rust-analyzer (the pinned toolchain's component) and the fixture's crates from crates.io
//! (rust-analyzer runs `cargo metadata` and the build scripts). The index's project root is replaced by
//! a fixed name so that no local path ends up in the repository.
use atlas_extract::workspace::Workspace;
use protobuf::Message;

#[path = "../tests/svc_input.rs"]
mod svc_input;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = svc_input::dir().canonicalize()?;
    let raw = std::env::temp_dir().join(format!("extract-svc-{}.scip", std::process::id()));
    let status = std::process::Command::new("rust-analyzer")
        .args(["scip", "."])
        .arg("--output")
        .arg(&raw)
        .current_dir(&dir)
        .stdout(std::process::Stdio::null())
        .status()?;
    if !status.success() {
        return Err(format!("rust-analyzer scip: {status}").into());
    }
    let mut idx = scip::types::Index::parse_from_bytes(&std::fs::read(&raw)?)?;
    std::fs::remove_file(&raw)?;
    idx.metadata.mut_or_insert_default().project_root = "file:///extract-svc".into();
    idx.metadata
        .mut_or_insert_default()
        .tool_info
        .mut_or_insert_default()
        .arguments
        .clear();
    // rust-analyzer on Windows writes document paths with `\`
    for d in &mut idx.documents {
        d.relative_path = d.relative_path.replace('\\', "/");
    }
    let bytes = idx.write_to_bytes()?;
    for var in ["HOME", "USERPROFILE"] {
        let home = std::env::var(var).unwrap_or_default();
        if !home.is_empty() && bytes.windows(home.len()).any(|w| w == home.as_bytes()) {
            return Err("색인에 홈 경로가 남아 있음".into());
        }
    }
    std::fs::write(dir.join("index.scip"), &bytes)?;
    let ws = Workspace::load(&dir)?;
    std::fs::write(
        dir.join("workspace.json"),
        serde_json::to_string_pretty(&ws)? + "\n",
    )?;
    let (index, ws) = svc_input::load();
    let (atlas, report) = svc_input::build(&index, &ws);
    std::fs::write(dir.join("atlas-data.json"), atlas_extract::to_text(&atlas))?;
    println!(
        "index.scip {} B, 함수 {}, 엣지 {:?}, 테스트 {}",
        bytes.len(),
        report.functions,
        report.edges,
        report.tests
    );
    Ok(())
}
