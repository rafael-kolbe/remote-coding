//! `remote-coding`: one binary, one subcommand per role.
//!
//! The roles (see `PLAN.md`, "Componentes") arrive phase by phase: `mcp`
//! (desktop tools for Claude Code) in phase 1, `serve` (the live screen for
//! the phone) in phase 2, and the PC-only administration commands (`pair`,
//! `totp-setup`, `devices`, `stop`) in phase 3. Administration stays a
//! subcommand on purpose: it must never be reachable over the network.

mod mcp;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// Command-line interface.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// The roles of the binary.
#[derive(Debug, Subcommand)]
enum Command {
    /// MCP server on stdin/stdout with the desktop's screen, mouse, keyboard
    /// and windows as tools. Started by Claude Code, not by hand:
    /// `claude mcp add --scope user desktop -- remote-coding mcp`.
    Mcp,
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Mcp => mcp::run(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // stderr, never stdout: stdout carries the MCP protocol, and
            // Claude Code shows the server's stderr when it fails to start.
            eprintln!("remote-coding: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Cli, Command};
    use clap::{CommandFactory, Parser};

    /// clap checks the CLI definition only when it is parsed; this catches a
    /// broken definition (clashing flags, bad defaults) at test time instead.
    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn version_comes_from_the_crate() {
        let version = Cli::command().render_version();
        assert!(version.contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn parses_the_mcp_subcommand_and_requires_one() {
        let cli = Cli::try_parse_from(["remote-coding", "mcp"]).unwrap();
        assert!(matches!(cli.command, Command::Mcp));
        assert!(Cli::try_parse_from(["remote-coding"]).is_err());
        assert!(Cli::try_parse_from(["remote-coding", "nope"]).is_err());
    }
}
