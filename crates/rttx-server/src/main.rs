//! The rttx server.
//!
//! One executable plays every part, chosen by its first argument: `attach` is
//! what clients run to reach the server, `keeper` and `worker` are the two
//! processes the server consists of (see [`keeper`]), and the remaining
//! commands inspect or stop a running server.

mod attach;
mod ctl;
mod keeper;
mod paths;
mod wire;
mod worker;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

use crate::paths::Paths;

#[derive(Parser)]
#[command(
    name = "rttx-server",
    version,
    about = "Keeps terminals alive on this host for rttx"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Speak the rttx protocol on standard input and output, starting the
    /// server if it is not running.
    Attach,
    /// Hold the terminals. Started by `attach`.
    #[command(hide = true)]
    Keeper {
        /// Take over the terminals handed over on standard input.
        #[arg(long)]
        resume: bool,
    },
    /// Serve clients. Started by the keeper.
    #[command(hide = true)]
    Worker,
    /// List the panes the server holds.
    List,
    /// Stop the server. Panes are saved and come back at the next start.
    Stop {
        /// Close the panes for good instead of saving them.
        #[arg(long)]
        close_panes: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("RTTX_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let paths = Paths::from_env();
    let result = match cli.command {
        Command::Attach => attach::run(&paths),
        Command::Keeper { resume } => keeper::run(&paths, resume),
        Command::Worker => worker::run(&paths),
        Command::List => ctl::list(&paths),
        Command::Stop { close_panes } => ctl::stop(&paths, close_panes),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "rttx-server failed");
            ExitCode::FAILURE
        }
    }
}
