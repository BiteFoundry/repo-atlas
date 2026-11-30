//! CLI binary defining `run`, hidden `batch-worker`, and `check` (negative controls).
use clap_shim::{Parser, Subcommand};
use std::process::{Command as ProcessCommand, ExitCode};

#[derive(Parser)]
#[command(
    name = "batch-tool",
    about = "Runs items serially or via worker processes"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Runs a batch of two items with the given worker count.
    Run { jobs: usize },
    /// Hidden child worker subcommand.
    #[command(hide = true)]
    BatchWorker,
    /// Runs negative-control code paths that must not create spawn edges to `handle_worker`.
    Check,
}

fn parse_cli() -> Result<Cli, String> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("run") => {
            let mut jobs = 1usize;
            while let Some(a) = args.next() {
                if a == "--jobs" {
                    let v = args
                        .next()
                        .ok_or_else(|| "missing --jobs value".to_string())?;
                    jobs = v.parse().map_err(|_| format!("bad jobs: {v}"))?;
                }
            }
            Ok(Cli {
                command: Command::Run { jobs },
            })
        }
        Some("batch-worker") => Ok(Cli {
            command: Command::BatchWorker,
        }),
        Some("check") => Ok(Cli {
            command: Command::Check,
        }),
        other => Err(format!("unknown command: {other:?}")),
    }
}

fn dispatch(cli: Cli) -> std::io::Result<()> {
    match cli.command {
        Command::Run { jobs } => run_batch(jobs),
        Command::BatchWorker => {
            worker_core::handle_worker(std::io::stdin().lock(), std::io::stdout().lock())
        }
        Command::Check => run_negatives(),
    }
}

/// Positive path: builds a `current_exe() + "batch-worker"` factory and passes it through
/// `worker_core::Plan` into `worker_core::execute`.
fn run_batch(jobs: usize) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let worker = move || {
        let mut c = ProcessCommand::new(&exe);
        c.arg("batch-worker");
        c
    };
    let plan = worker_core::Plan {
        jobs,
        worker: Some(&worker),
    };
    let out = worker_core::execute(&plan, &["alpha", "beta"])?;
    println!("{}", out.join(","));
    Ok(())
}

/// Negative control 1: command constructed with `current_exe() + "batch-worker"`, never executed.
fn neg_constructed_not_spawned() -> std::io::Result<bool> {
    let exe = std::env::current_exe()?;
    let mut c = ProcessCommand::new(&exe);
    c.arg("batch-worker");
    Ok(!c.get_program().is_empty())
}

/// Negative control 2: factory stored in `Plan` that is never passed to `execute`, plus passed to
/// `ignore_factory` which never invokes it.
fn neg_unused_plan_factory() -> std::io::Result<usize> {
    let exe = std::env::current_exe()?;
    let worker = move || {
        let mut c = ProcessCommand::new(&exe);
        c.arg("batch-worker");
        c
    };
    let _unused = worker_core::Plan {
        jobs: 2,
        worker: Some(&worker),
    };
    Ok(worker_core::ignore_factory(&worker))
}

/// Negative control 3: different executable invoked with the same literal subcommand name.
fn neg_other_exe_same_subcommand(exec: bool) -> std::io::Result<()> {
    if exec {
        let _ = ProcessCommand::new("other-tool")
            .arg("batch-worker")
            .status()?;
    }
    Ok(())
}

/// Negative control 4: `current_exe()` invoked with dynamic/unresolvable argv (mirrors rerun).
fn neg_dynamic_args(exec: bool) -> std::io::Result<()> {
    if exec {
        let exe = std::env::current_exe()?;
        let _ = ProcessCommand::new(exe)
            .args(std::env::args_os().skip(1))
            .status()?;
    }
    Ok(())
}

/// Negative control 5: `current_exe()` invoked with a literal that matches no registered subcommand.
fn neg_unknown_subcommand(exec: bool) -> std::io::Result<()> {
    if exec {
        let exe = std::env::current_exe()?;
        let _ = ProcessCommand::new(exe).arg("no-such-cmd").status()?;
    }
    Ok(())
}

/// Negative control 6: passes `worker: None` so no worker process can be spawned.
fn neg_serial_none() -> std::io::Result<Vec<String>> {
    let plan = worker_core::Plan {
        jobs: 2,
        worker: None,
    };
    worker_core::execute(&plan, &["solo"])
}

fn run_negatives() -> std::io::Result<()> {
    let _ = neg_constructed_not_spawned()?;
    let _ = neg_unused_plan_factory()?;
    neg_other_exe_same_subcommand(false)?;
    neg_dynamic_args(false)?;
    neg_unknown_subcommand(false)?;
    let _ = neg_serial_none()?;
    Ok(())
}

fn main() -> ExitCode {
    match parse_cli()
        .map_err(std::io::Error::other)
        .and_then(dispatch)
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("batch-tool: {e}");
            ExitCode::FAILURE
        }
    }
}
