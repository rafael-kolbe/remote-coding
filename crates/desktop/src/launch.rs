//! Starting programs the way the desktop does: applications by their
//! `.desktop` entry (`gtk-launch`), URLs and files with their default
//! handler (`xdg-open`).
//!
//! Targets are validated when built ([`LaunchTarget`]), so nothing reaches
//! the command line that could be read as an option or run an arbitrary
//! command: an application id from the catalog, an `http(s)` URL, an
//! absolute path that exists.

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
    /// [`Error::Invalid`] unless `path` is absolute and exists. A relative
    /// path would depend on the server's working directory, which the caller
    /// cannot see.
    pub fn path(path: &Path) -> Result<Self> {
        if !path.is_absolute() {
            return Err(Error::invalid(format!(
                "{} is not an absolute path",
                path.display()
            )));
        }
        let path = path
            .canonicalize()
            .map_err(|error| Error::invalid(format!("cannot open {}: {error}", path.display())))?;
        Ok(Self::Path(path))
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
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemLauncher;

impl Launcher for SystemLauncher {
    fn launch(&self, target: &LaunchTarget) -> Result<()> {
        let (program, args) = target.command();
        let mut command = Command::new(program);
        command.args(args);
        spawn_detached(command, Duration::from_secs(5))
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
    fn paths_must_be_absolute_and_exist() {
        let dir = tempfile::tempdir().unwrap();
        let target = LaunchTarget::path(dir.path()).unwrap();
        assert_eq!(
            target,
            LaunchTarget::Path(dir.path().canonicalize().unwrap())
        );
        assert!(LaunchTarget::path(Path::new("relative/file")).is_err());
        assert!(LaunchTarget::path(&dir.path().join("missing")).is_err());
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
