//! `remote-coding`: one binary, one subcommand per role.
//!
//! The roles (see `PLAN.md`, "Componentes") arrive phase by phase: `mcp`
//! (desktop tools for Claude Code) in phase 1, `serve` (the live screen for
//! the phone) in phase 2, and the PC-only administration commands (`pair`,
//! `totp-setup`, `devices`, `stop`) in phase 3. Administration stays a
//! subcommand on purpose: it must never be reachable over the network.

use clap::Parser;

/// Command-line interface. Without a subcommand there is nothing to run yet,
/// so `--help` and `--version` are all it answers.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {}

fn main() {
    Cli::parse();
}

#[cfg(test)]
mod tests {
    use super::Cli;
    use clap::CommandFactory;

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
}
