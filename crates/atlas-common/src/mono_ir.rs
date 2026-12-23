//! Workspace LLVM IR evidence for calls and vtable entries.

mod contract;
mod debug;
mod graph;
mod nrvo;
mod project;
mod raw;
mod scan;

pub use debug::DebugIndex;
pub use graph::{CppCallSite, CppOrdCallSite};
pub use raw::{UnitIr, parse_air1, parse_unit_ir, parse_unit_ir_json};
pub use scan::{
    CppScan, Pair, Scan, Step, contract_units, contract_units_cpp, contract_units_filtered,
    scan_ir_files,
};

use std::path::PathBuf;

type CallLine = (usize, u32);

#[derive(Default)]
pub struct Input {
    pub workspace: PathBuf,
    pub files: Vec<PathBuf>,
    pub complete: bool,
    pub expected_targets: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    Rust,
    Cpp,
}
