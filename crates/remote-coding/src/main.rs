//! `remote-coding`: one binary, one subcommand per role.
//!
//! The roles (see `PLAN.md`, "Componentes") arrive phase by phase: `mcp`
//! (desktop tools for Claude Code) in phase 1, `serve` (the live screen for
//! the phone) in phase 2, and the PC-only administration commands (`pair`,
//! `totp-setup`, `devices`, `stop`) in phase 3. Administration stays a
//! subcommand on purpose: it must never be reachable over the network.

mod mcp;
mod serve;

use std::{net::SocketAddr, path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand, ValueEnum};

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
    /// and windows as tools. Started by Claude Code inside the project's
    /// container (`docker exec -i remote-coding remote-coding mcp`), so the
    /// tools exist only while the container runs.
    Mcp {
        /// Where opened apps, URLs and files run: `direct` here, or
        /// `host-session` in the host user's systemd session (from the
        /// container, whose own programs the user would never see).
        #[arg(long, value_enum, env = "REMOTE_CODING_LAUNCHER", default_value_t)]
        launcher: Launcher,
    },
    /// The screen daemon: serves the PWA and streams the screen to it, with
    /// direct control. No authentication yet: keep it on loopback.
    Serve {
        /// Address to listen on. In the container it is 0.0.0.0, and Docker
        /// publishes the port on the host's loopback only.
        #[arg(long, env = "REMOTE_CODING_LISTEN", default_value = "127.0.0.1:8084")]
        listen: SocketAddr,
        /// The built PWA (`web/dist`).
        #[arg(long, env = "REMOTE_CODING_WEB_DIR", default_value = "web/dist")]
        web_dir: PathBuf,
        /// Another host name requests may be addressed to, besides
        /// localhost (the public name, from phase 4). Repeatable.
        #[arg(long = "allow-host")]
        allow_hosts: Vec<String>,
    },
}

/// `--launcher` values, mapped onto [`desktop::SystemLauncher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
enum Launcher {
    /// Children of this process, on this machine.
    #[default]
    Direct,
    /// `systemd-run --user` in the host's session.
    HostSession,
}

impl From<Launcher> for desktop::SystemLauncher {
    fn from(launcher: Launcher) -> Self {
        match launcher {
            Launcher::Direct => Self::Direct,
            Launcher::HostSession => Self::HostSession,
        }
    }
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Mcp { launcher } => mcp::run(launcher.into()),
        Command::Serve {
            listen,
            web_dir,
            allow_hosts,
        } => serve::start(listen, web_dir, &allow_hosts),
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
    use super::{Cli, Command, Launcher};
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
        assert!(matches!(cli.command, Command::Mcp { .. }));
        assert!(Cli::try_parse_from(["remote-coding"]).is_err());
        assert!(Cli::try_parse_from(["remote-coding", "nope"]).is_err());
    }

    #[test]
    fn the_launcher_is_chosen_by_flag() {
        let cli = Cli::try_parse_from(["remote-coding", "mcp", "--launcher", "host-session"]);
        assert!(matches!(
            cli.unwrap().command,
            Command::Mcp {
                launcher: Launcher::HostSession
            }
        ));
        assert!(Cli::try_parse_from(["remote-coding", "mcp", "--launcher", "bogus"]).is_err());
    }
}
