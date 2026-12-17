//! Starting programs the way the desktop does: applications by their
//! `.desktop` entry (`gtk-launch`), URLs and files with their default
//! handler (`xdg-open`).
//!
//! Targets are validated when built ([`LaunchTarget`]), so nothing reaches
//! the command line that could be read as an option or run an arbitrary
//! command: an application id from the catalog, an `http(s)` URL, an
//! absolute path.
//!
//! The helpers run either here ([`SystemLauncher::Direct`]) or, when this
//! process lives in a container, in the user's session on the host
//! ([`SystemLauncher::HostSession`]): opened apps must appear on the PC's
//! desktop, not inside the container.

use std::{
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

use url::Url;

use crate::{Error, Result, apps::AppEntry};

/// Something to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchTarget {
    /// An application, by its desktop entry id (`org.gnome.Nautilus`).
    App(String),
    /// A web page, in the default browser.
    Url(Url),
    /// A file or folder, in its default application.
    Path(PathBuf),
}

impl LaunchTarget {
    /// The application of a catalog entry.
    #[must_use]
    pub fn app(entry: &AppEntry) -> Self {
        Self::App(entry.id.clone())
    }

    /// A web page.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] unless `text` is an absolute `http` or `https` URL:
    /// other schemes (`file:`, custom handlers) would open arbitrary local
    /// programs behind the user's back.
    pub fn url(text: &str) -> Result<Self> {
        let url = Url::parse(text.trim())
            .map_err(|error| Error::invalid(format!("{text:?} is not a URL: {error}")))?;
        match url.scheme() {
            "http" | "https" => Ok(Self::Url(url)),
            scheme => Err(Error::invalid(format!(
                "only http and https URLs can be opened, not {scheme}:; \
                 use open_path for local files"
            ))),
        }
    }

    /// A file or folder.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] unless `path` is absolute: a relative path would
    /// depend on the server's working directory, which the caller cannot
    /// see. Whether it exists is not checked here, because this process may
    /// not see the host's files; the opener reports a missing one.
    pub fn path(path: &Path) -> Result<Self> {
        if path.is_absolute() {
            Ok(Self::Path(path.to_owned()))
        } else {
            Err(Error::invalid(format!(
                "{} is not an absolute path",
                path.display()
            )))
        }
    }

    /// The program and arguments that open this target.
    fn command(&self) -> (&'static str, Vec<String>) {
        match self {
            Self::App(id) => ("gtk-launch", vec![id.clone()]),
            Self::Url(url) => ("xdg-open", vec![url.to_string()]),
            Self::Path(path) => ("xdg-open", vec![path.display().to_string()]),
        }
    }
}

/// Opens [`LaunchTarget`]s.
pub trait Launcher: Send + Sync {
    /// Opens `target` and returns once it has been handed to the desktop.
    ///
    /// # Errors
    ///
    /// [`Error::Launch`] when the helper program cannot start or reports a
    /// failure.
    fn launch(&self, target: &LaunchTarget) -> Result<()>;
}

/// Opens targets with `gtk-launch` and `xdg-open`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SystemLauncher {
    /// Runs the helpers as children of this process, on this machine.
    #[default]
    Direct,
    /// Runs the helpers in the user's systemd session on the host, through
    /// `systemd-run --user`. For a container that shares the host's session
    /// bus and runs as the same user: the user manager has the session's
    /// `$DISPLAY`, so what it starts opens on the PC's desktop.
    HostSession,
}

impl SystemLauncher {
    /// The command that opens `target`.
    fn command(self, target: &LaunchTarget) -> Command {
        let (program, args) = target.command();
        match self {
            Self::Direct => {
                let mut command = Command::new(program);
                command.args(args);
                command
            }
            Self::HostSession => {
                let mut command = Command::new("systemd-run");
                // --wait hands back the helper's exit status. KillMode=process
                // stops only the helper when it exits: the application it
                // started shares its cgroup and would otherwise be killed
                // with it.
                command
                    .args(["--user", "--wait", "--collect", "--quiet"])
                    .args(["--property=KillMode=process", "--"])
                    .arg(program)
                    .args(args);
                command
            }
        }
    }
}

impl Launcher for SystemLauncher {
    fn launch(&self, target: &LaunchTarget) -> Result<()> {
        spawn_detached(self.command(target), Duration::from_secs(5))
    }
}

/// Starts `command` cut off from this process and waits up to `patience`
/// for it to finish.
///
/// Its standard streams go to `/dev/null`: the MCP server speaks its
/// protocol on stdout, and a child writing there would corrupt it. It gets
/// its own process group, so a signal to the server (Ctrl+C, the session
/// ending) does not take the opened application down with it.
///
/// `gtk-launch` and `xdg-open` hand the target to the desktop and exit, so a
/// failure shows as a non-zero status within `patience`. A helper still
/// running after that is left alone, with a thread waiting on it so it does
/// not linger as a zombie.
fn spawn_detached(mut command: Command, patience: Duration) -> Result<()> {
    use std::os::unix::process::CommandExt as _;

    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|source| Error::Launch {
            program: program.clone(),
            source,
        })?;
    let deadline = Instant::now() + patience;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return check_status(&program, status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                std::thread::spawn(move || child.wait());
                return Ok(());
            }
            Err(source) => return Err(Error::Launch { program, source }),
        }
    }
}

fn check_status(program: &str, status: ExitStatus) -> Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(Error::Launch {
            program: program.to_owned(),
            source: std::io::Error::other(format!("it exited with {status}")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_must_be_http_or_https() {
        assert!(LaunchTarget::url("https://example.com/a?b=c").is_ok());
        assert!(LaunchTarget::url(" http://localhost:8084 ").is_ok());
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "mailto:a@b.c",
            "ssh://host",
            "example.com",
            "-x",
            "",
        ] {
            assert!(LaunchTarget::url(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn paths_must_be_absolute() {
        let target = LaunchTarget::path(Path::new("/home/user/notes.txt")).unwrap();
        assert_eq!(target, LaunchTarget::Path("/home/user/notes.txt".into()));
        assert!(LaunchTarget::path(Path::new("relative/file")).is_err());
        assert!(LaunchTarget::path(Path::new("-rf")).is_err());
    }

    fn argv(command: &Command) -> Vec<String> {
        std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(|part| part.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn host_session_wraps_the_helper_in_systemd_run() {
        let target = LaunchTarget::App("firefox".into());
        assert_eq!(
            argv(&SystemLauncher::Direct.command(&target)),
            ["gtk-launch", "firefox"]
        );
        let wrapped = argv(&SystemLauncher::HostSession.command(&target));
        assert_eq!(wrapped[..2], ["systemd-run", "--user"]);
        assert!(wrapped.contains(&"--wait".to_owned()));
        assert!(wrapped.contains(&"--property=KillMode=process".to_owned()));
        // The helper and its target come after "--", so they can never be
        // read as options of systemd-run.
        assert_eq!(
            wrapped[wrapped.len() - 3..],
            ["--", "gtk-launch", "firefox"]
        );
    }

    #[test]
    fn commands_put_the_validated_target_as_the_only_argument() {
        let app = LaunchTarget::App("org.gnome.Nautilus".into());
        assert_eq!(
            app.command(),
            ("gtk-launch", vec!["org.gnome.Nautilus".into()])
        );
        let url = LaunchTarget::url("https://example.com").unwrap();
        assert_eq!(
            url.command(),
            ("xdg-open", vec!["https://example.com/".into()])
        );
        let path = LaunchTarget::Path("/tmp".into());
        assert_eq!(path.command(), ("xdg-open", vec!["/tmp".into()]));
    }

    #[test]
    fn spawn_detached_reports_exit_status_and_missing_programs() {
        let patience = Duration::from_secs(5);
        assert!(spawn_detached(Command::new("true"), patience).is_ok());
        assert!(matches!(
            spawn_detached(Command::new("false"), patience),
            Err(Error::Launch { .. })
        ));
        assert!(matches!(
            spawn_detached(Command::new("/nonexistent/program"), patience),
            Err(Error::Launch { .. })
        ));
    }

    #[test]
    fn spawn_detached_leaves_long_running_helpers_alone() {
        let mut command = Command::new("sleep");
        command.arg("2");
        let started = Instant::now();
        assert!(spawn_detached(command, Duration::from_millis(100)).is_ok());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn spawn_detached_keeps_the_child_off_our_stdout() {
        // A shell that fails unless its own stdout ($$, not the command
        // substitution's pipe) is /dev/null.
        let mut command = Command::new("sh");
        command.args(["-c", r#"[ "$(readlink /proc/$$/fd/1)" = /dev/null ]"#]);
        assert!(spawn_detached(command, Duration::from_secs(5)).is_ok());
    }
}
