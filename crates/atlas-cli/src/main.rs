//! repo-atlas: builds atlas data from a Rust workspace or a C/C++ repository, checks it, and packs
//! it with the viewer into one offline HTML file.
#![forbid(unsafe_code)]

mod args;
mod build;
mod cache_cmd;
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
mod migrate;
mod mir;
mod output_guard;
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

#[cfg(all(not(target_arch = "wasm32"), not(feature = "dhat-heap")))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(all(not(target_arch = "wasm32"), feature = "dhat-heap"))]
#[global_allocator]
static GLOBAL: dhat::Alloc = dhat::Alloc;

fn run(cli: Cli) -> Result<ExitCode, Failure> {
    if matches!(cli.command, Command::CppWorker) {
        on_worker_stack(|| {
            let mut stdout = std::io::stdout().lock();
            atlas_cpp::worker_lines(std::io::stdin().lock(), &mut stdout)
        })?;
        return Ok(ExitCode::SUCCESS);
    }
    let mut stdout = std::io::stdout().lock();
    let done: Result<(), Failure> = match cli.command {
        Command::Cdb { cmd } => return cdb::run(cmd),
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

/// Runs `work` on a thread with a 16 MiB stack: libclang recurses deeply into some sources, past
/// the 1 MiB (Windows) or 8 MiB (Linux) of the main thread. A panic in it goes on in the caller.
fn on_worker_stack<T: Send + 'static>(
    work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    use anyhow::Context;
    let thread = std::thread::Builder::new()
        .name("cpp-worker".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(work)
        .context("cpp-worker 스레드 시작 실패")?;
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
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
        Command::Cache(args) => cache_cmd::run(args, stdout),
        Command::Update(args) => update::run(args, stdout),
        Command::Migrate(args) => migrate::run(&args, stdout),
        Command::Gate(args) => gate::run(&args, stdout),
        Command::Pack {
            file,
            out,
            overwrite,
            encoding,
            template,
        } => run_pack(&file, out, encoding, template.as_deref(), overwrite, stdout),
        _ => unreachable!("cdb, cpp-worker and mcp are handled by run"),
    }
}

fn main() -> ExitCode {
    #[cfg(all(not(target_arch = "wasm32"), feature = "dhat-heap"))]
    let _profiler = dhat::Profiler::builder()
        .file_name(std::env::var_os("ATLAS_DHAT_OUT").unwrap_or_else(|| "dhat-heap.json".into()))
        .build();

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

#[cfg(test)]
mod worker_stack_tests {
    use super::on_worker_stack;

    #[test]
    fn worker_thread_holds_12_mib_on_its_stack() {
        let sum = on_worker_stack(|| {
            assert_eq!(std::thread::current().name(), Some("cpp-worker"));
            let mut frame = [1u8; 12 << 20];
            std::hint::black_box(&mut frame);
            Ok(frame.iter().map(|&b| usize::from(b)).sum::<usize>())
        })
        .unwrap();
        assert_eq!(sum, 12 << 20);
    }

    #[test]
    fn worker_panic_reaches_the_caller() {
        let caught = std::panic::catch_unwind(|| {
            on_worker_stack(|| -> anyhow::Result<()> { panic!("worker") })
        });
        assert!(caught.is_err());
    }
}
