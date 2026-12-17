//! `remote-coding`: one binary, one subcommand per role.
//!
//! The roles (see `PLAN.md`, "Componentes"): `mcp` (desktop tools for
//! Claude Code), `serve` (the live screen for the phone), and the PC-only
//! administration commands (`pair`, `devices`, `control`, `totp-setup`,
//! `totp-confirm`). Administration stays a subcommand on purpose: it must
//! never be reachable over the network. It reaches the running daemon
//! through a unix socket in the private data directory (see `admin.rs`).

mod admin;
mod auth;
mod commands;
mod mcp;
mod serve;

use std::{net::SocketAddr, path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand, ValueEnum};

use crate::auth::access::AccessConfig;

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
    /// The screen daemon: serves the PWA and streams the screen to a
    /// signed-in phone, with direct control.
    Serve {
        /// TCP address to listen on. Anywhere but loopback it needs
        /// Cloudflare Access (`--access-team`, `--access-aud`): in the
        /// container it is the Docker network nginx reaches it on.
        #[arg(long, env = "REMOTE_CODING_LISTEN", default_value = "127.0.0.1:8084")]
        listen: SocketAddr,
        /// Also serve on `local.sock` in the data directory, for the phone
        /// through `adb reverse` (no Access: nothing on the network reaches
        /// it).
        #[arg(long, env = "REMOTE_CODING_LOCAL_SOCKET")]
        local_socket: bool,
        /// The built PWA (`web/dist`).
        #[arg(long, env = "REMOTE_CODING_WEB_DIR", default_value = "web/dist")]
        web_dir: PathBuf,
        /// The address the phone opens the PWA at through TCP: the domain
        /// (`https://…`) behind Access. For pairing QR codes, and the only
        /// host name the tunnel's requests may name.
        #[arg(
            long,
            env = "REMOTE_CODING_PUBLIC_URL",
            default_value = "http://localhost:8084"
        )]
        public_url: String,
        /// The Cloudflare Access team domain, `<team>.cloudflareaccess.com`.
        #[arg(long, env = "REMOTE_CODING_ACCESS_TEAM", requires = "access_aud")]
        access_team: Option<String>,
        /// The Access application's audience tag (AUD).
        #[arg(long, env = "REMOTE_CODING_ACCESS_AUD", requires = "access_team")]
        access_aud: Option<String>,
    },
    /// Shows a QR code that pairs one phone (valid for two minutes).
    Pair {
        /// The name to list the phone under.
        #[arg(long, default_value = "phone")]
        name: String,
        /// Pair through `adb reverse` (<http://localhost:8084> on the phone)
        /// instead of the domain.
        #[arg(long)]
        local: bool,
    },
    /// Lists the paired devices; `devices revoke <id>` unpairs one.
    Devices {
        #[command(subcommand)]
        action: Option<DevicesAction>,
    },
    /// Shows, or switches on or off, direct control from the phone
    /// (viewing goes on either way).
    Control {
        /// The new setting; leave out to only show it.
        #[arg(value_enum)]
        state: Option<Switch>,
    },
    /// Makes the TOTP secret for the authenticator app (a QR code).
    TotpSetup {
        /// Make a new secret even though one is set up.
        #[arg(long)]
        replace: bool,
    },
    /// Activates the secret from `totp-setup` with a code from the app.
    TotpConfirm {
        /// The 6-digit code the app shows.
        code: String,
    },
}

/// `devices` subcommands.
#[derive(Debug, Subcommand)]
enum DevicesAction {
    /// Unpairs a device: its sessions and open connections end now.
    Revoke {
        /// The id `devices` lists.
        id: String,
    },
}

/// `control` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Switch {
    /// Taps and typing reach the PC.
    On,
    /// Viewing only.
    Off,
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
            local_socket,
            web_dir,
            public_url,
            access_team,
            access_aud,
        } => access_team
            .zip(access_aud)
            .map(|(team, aud)| AccessConfig::new(&team, &aud))
            .transpose()
            .map_err(Into::into)
            .and_then(|access| {
                serve::start(serve::Options {
                    listen: Some(listen),
                    local_socket,
                    web_dir,
                    public_url,
                    access,
                })
            }),
        Command::Pair { name, local } => commands::pair(&name, local),
        Command::Devices { action: None } => commands::devices(),
        Command::Devices {
            action: Some(DevicesAction::Revoke { id }),
        } => commands::revoke(&id),
        Command::Control { state } => commands::control(state.map(|state| state == Switch::On)),
        Command::TotpSetup { replace } => commands::totp_setup(replace),
        Command::TotpConfirm { code } => commands::totp_confirm(&code),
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
