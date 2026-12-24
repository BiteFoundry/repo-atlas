#![allow(dead_code)] // Wave 0 stub; Lane 7 implements `repo-atlas cache prune`.

use clap::{Args, Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum CacheOutputFormat {
    #[default]
    Text,
    Json,
}

#[derive(Debug, Args)]
pub struct CacheArgs {
    #[command(subcommand)]
    pub command: CacheCommand,
}

#[derive(Debug, Subcommand)]
pub enum CacheCommand {
    /// Remove stale C++ translation-unit and PCH cache entries safely.
    Prune {
        #[arg(long, value_name = "DIR")]
        cache_dir: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        all: bool,
        #[arg(long, value_enum, default_value_t = CacheOutputFormat::Text)]
        format: CacheOutputFormat,
    },
}
