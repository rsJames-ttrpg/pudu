//! CLI surface and dispatch.

pub mod buckify;
pub mod config_check;
pub mod context;
pub mod debug;
pub mod fixups;
pub mod fixups_update;
pub mod init;
pub mod stub;
pub mod toolchain;
pub mod vendor;

use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// The release workflow sets `PUDU_BUILD_VERSION` at compile time so a
/// binary built from `main` can name its commit; otherwise it is the crate
/// version.
const VERSION: &str = match option_env!("PUDU_BUILD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Parser, Debug)]
#[command(
    name = "pudu",
    version = VERSION,
    about = "Translate pnpm-lock.yaml into Buck2 build rules"
)]
pub struct Cli {
    /// Change to this directory before running.
    #[arg(short = 'C', global = true, value_name = "PATH")]
    pub directory: Option<PathBuf>,

    /// Increase log verbosity (-v, -vv).
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Forbid all network access.
    #[arg(long, global = true)]
    pub no_network: bool,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Scaffold a pudu project.
    Init {
        /// Overwrite existing files.
        #[arg(long)]
        force: bool,
        /// Load `NodeToolchainInfo` from this `.bzl` label rather than a
        /// `toolchains.bzl` written beside the generated files, so several
        /// pudu trees can share one Node toolchain. Nothing is written to
        /// `toolchains/BUCK`.
        #[arg(long, value_name = "LABEL")]
        toolchain_bzl: Option<String>,
        /// Directory to scaffold (default: current directory).
        path: Option<PathBuf>,
    },
    /// Inspect pudu.toml.
    Config {
        #[command(subcommand)]
        command: ConfigCommands,
    },
    /// Fetch tarballs and write packages.toml.
    Vendor {
        /// Exit non-zero if packages.toml is stale.
        #[arg(long)]
        check: bool,
        /// Maximum parallel downloads.
        #[arg(long, value_name = "N", default_value_t = 8)]
        jobs: usize,
    },
    /// Emit BUCK, pudu.bzl, and config/BUCK.
    Buckify {
        /// Exit non-zero if generated files are stale.
        #[arg(long)]
        check: bool,
    },
    /// Show a package's fixup, or move the community registry's pin.
    #[command(arg_required_else_help = true)]
    Fixups {
        #[command(subcommand)]
        command: FixupsCommands,
    },
    /// Cross-check the lockfile against advisories. [UNIMPLEMENTED — Phase 2]
    Audit,
    /// Report unreferenced vendored tarballs. [UNIMPLEMENTED — Phase 2]
    Unused,
    /// Developer inspection commands.
    #[command(hide = true)]
    Debug {
        #[command(subcommand)]
        command: DebugCommands,
    },
}

/// Subcommands of the hidden `pudu debug` surface. No stability promise.
#[derive(Subcommand, Debug)]
pub enum DebugCommands {
    /// Print the instance graph as JSON.
    PrintGraph,
    /// Print the per-platform pruning view as JSON.
    Platforms,
}

#[derive(Subcommand, Debug)]
pub enum FixupsCommands {
    /// Print a package's effective fixup as TOML.
    Show {
        /// Package name, e.g. `debug` or `@scope/name`.
        package: String,
    },
    /// Resolve a registry revision to a commit, re-vendor at it, and pin it.
    Update {
        /// Branch, tag or commit to move to; the default branch if omitted.
        #[arg(long, value_name = "REV")]
        rev: Option<String>,
        /// Maximum parallel downloads.
        #[arg(long, value_name = "N", default_value_t = 8)]
        jobs: usize,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigCommands {
    /// Validate pudu.toml.
    Check {
        /// Output format.
        #[arg(long, value_name = "FORMAT", value_enum, default_value_t = config_check::OutputFormat::Human)]
        format: config_check::OutputFormat,
    },
}

impl Cli {
    pub fn run(self) -> anyhow::Result<()> {
        if let Some(dir) = &self.directory {
            // Typed, so a bad `-C` exits 2 like pudu's other usage refusals
            // (spec §6.1) and prints with a `code` like every other
            // diagnostic, rather than falling through to the unclassified 1.
            std::env::set_current_dir(dir).map_err(|source| {
                crate::error::CliError::BadDirectory {
                    path: dir.clone(),
                    source,
                }
            })?;
        }

        let no_network = self.no_network;
        let verbose = self.verbose > 0;
        match self.command {
            Commands::Init {
                force,
                toolchain_bzl,
                path,
            } => init::run(force, toolchain_bzl, path),
            Commands::Config { command } => match command {
                ConfigCommands::Check { format } => config_check::run(format),
            },
            Commands::Vendor { check, jobs } => vendor::run(check, jobs, no_network, verbose),
            Commands::Buckify { check } => buckify::run(check, verbose),
            Commands::Fixups { command } => match command {
                FixupsCommands::Show { package } => fixups::show(&package),
                FixupsCommands::Update { rev, jobs } => {
                    fixups_update::run(rev, jobs, no_network, verbose)
                }
            },
            Commands::Audit => Err(stub::unimplemented("audit", "Phase 2")),
            Commands::Unused => Err(stub::unimplemented("unused", "Phase 2")),
            Commands::Debug { command } => match command {
                DebugCommands::PrintGraph => debug::print_graph(),
                DebugCommands::Platforms => debug::platforms(),
            },
        }
    }
}
