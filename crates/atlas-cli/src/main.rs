//! repo-atlas: builds atlas data from a Rust workspace or a C/C++ repository, checks it, and packs
//! it with the viewer into one offline HTML file.
#![forbid(unsafe_code)]

mod args;
mod build;
mod cdb;
mod chart;
mod cpp_build;
mod diff;
mod diff_data;
mod format;
mod gate;
mod ingest;
mod mcp;
mod merge;
mod mir;
mod run_build;
mod scip_cache;
mod script_build;
mod update;

#[cfg(test)]
mod tests;
use args::*;
use clap::Parser;
use cpp_build::{cpp_snapshot, rerun_with_found_libclang};
use format::*;
use run_build::{head_commit, load_config, run_build};
use std::process::ExitCode;

fn run(cli: Cli) -> Result<ExitCode, Failure> {
    let mut stdout = std::io::stdout().lock();
    let done: Result<(), Failure> = match cli.command {
        Command::Cdb { cmd } => return Ok(cdb::run(cmd)?),
        Command::CppWorker => {
            atlas_cpp::worker_lines(std::io::stdin().lock(), &mut stdout)?;
            Ok(())
        }
        Command::Mcp {
            file,
            data,
            report,
            delta,
            coverage,
            metrics,
            repo,
        } => mcp::run(
            mcp_slots(file, data)?,
            report.as_deref(),
            delta.as_deref(),
            coverage.as_deref(),
            metrics.as_deref(),
            repo.as_deref(),
            std::io::stdin().lock(),
            &mut stdout,
        ),
        command => run_data(command, &mut stdout),
    };
    done.map(|()| ExitCode::SUCCESS)
}

fn run_data(command: Command, stdout: &mut impl std::io::Write) -> Result<(), Failure> {
    match command {
        Command::Build(args) => run_build(args, stdout),
        Command::Validate { file, format } => run_validate(&file, format, stdout),
        Command::Diff {
            file,
            base,
            head,
            format,
        } => run_diff(&file, base.as_deref(), head.as_deref(), format, stdout),
        Command::DiffData {
            base,
            head,
            delta,
            format,
            renames,
            expect,
        } => diff_data::run(
            &base,
            head.as_deref(),
            delta.as_deref(),
            format,
            renames.as_deref(),
            expect.is_some(),
            stdout,
        ),
        Command::Tui { file } => run_tui(&file),
        Command::IngestCoverage(args) => print_summary(ingest::run_ingest_coverage(args)?, stdout),
        Command::IngestProfile(args) => print_summary(ingest::run_ingest_profile(args)?, stdout),
        Command::IngestHistory(args) => print_summary(ingest::run_ingest_history(args)?, stdout),
        Command::Update(args) => update::run(args, stdout),
        Command::Gate(args) => gate::run(&args, stdout),
        Command::Pack {
            file,
            out,
            encoding,
            template,
        } => run_pack(&file, out, encoding, template.as_deref(), stdout),
        _ => unreachable!("cdb, cpp-worker and mcp are handled by run"),
    }
}

fn main() -> ExitCode {
    if let Some(status) = mir::wrapper_entry() {
        return status;
    }
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(Failure::Data) => ExitCode::from(1),
        Err(Failure::Other(e)) => {
            eprintln!("repo-atlas: {e:#}");
            ExitCode::from(2)
        }
    }
}
