//! The data directory: where the PC keeps the TOTP secret, the hashes of
//! device and session tokens, and the audit log. Readable by its owner
//! only (directory `700`, files `600`); a directory others can read is
//! refused rather than fixed, since its secrets may already have leaked.

use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write as _},
    os::unix::{
        fs::{DirBuilderExt as _, FileTypeExt as _, OpenOptionsExt as _, PermissionsExt as _},
        net::UnixStream,
    },
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};

/// Variable naming the data directory (the container sets it).
pub(crate) const DATA_ENV: &str = "REMOTE_CODING_DATA";

/// The data directory, checked to be private.
#[derive(Debug, Clone)]
pub(crate) struct DataDir(PathBuf);

impl DataDir {
    /// `$REMOTE_CODING_DATA`, else `~/.local/share/remote-coding`.
    pub(crate) fn default_path() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os(DATA_ENV).filter(|path| !path.is_empty()) {
            return Some(PathBuf::from(path));
        }
        let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
        Some(Path::new(&home).join(".local/share/remote-coding"))
    }

    /// Opens `path`, creating it (mode `700`) if missing.
    ///
    /// # Errors
    ///
    /// When it cannot be created, is not a directory, or others than its
    /// owner may enter it.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        if !path.exists() {
            DirBuilder::new().recursive(true).mode(0o700).create(path)?;
        }
        let metadata = fs::metadata(path)?;
        if !metadata.is_dir() {
            return Err(io::Error::other(format!(
                "{} is not a directory",
                path.display()
            )));
        }
        let mode = metadata.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(io::Error::other(format!(
                "{} is open to other users (mode {mode:o}); its secrets may have leaked. \
                 Check it, then `chmod 700` it",
                path.display()
            )));
        }
        Ok(Self(path.to_owned()))
    }

    /// The path of `name` inside the directory.
    pub(crate) fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Reads a JSON file; `None` when it does not exist.
    ///
    /// # Errors
    ///
    /// When it exists but cannot be read or parsed.
    pub(crate) fn read_json<T: DeserializeOwned>(&self, name: &str) -> io::Result<Option<T>> {
        match fs::read(self.file(name)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|error| io::Error::other(format!("{name}: {error}"))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Replaces a JSON file atomically (a crash leaves the old or the new
    /// one, never half of one), mode `600`.
    ///
    /// # Errors
    ///
    /// When it cannot be written.
    pub(crate) fn write_json<T: Serialize>(&self, name: &str, value: &T) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
        let temporary = self.file(&format!(".{name}.tmp"));
        let mut file =
            private(OpenOptions::new().write(true).create(true).truncate(true)).open(&temporary)?;
        // A leftover temporary file from a crash keeps its old mode.
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, self.file(name))
    }

    /// Appends one line to a file, creating it (mode `600`).
    ///
    /// # Errors
    ///
    /// When it cannot be written.
    pub(crate) fn append_line(&self, name: &str, line: &str) -> io::Result<()> {
        let mut file =
            private(OpenOptions::new().append(true).create(true)).open(self.file(name))?;
        // One write: lines from the daemon and the MCP server, appending
        // at the same time, do not interleave.
        file.write_all(format!("{line}\n").as_bytes())
    }

    /// Binds a unix socket in the directory, mode `600`: only the PC's user
    /// can connect to it, and nothing on the network can. A socket left by
    /// a daemon that died is replaced; one a running daemon answers on is
    /// not. Needs a tokio runtime.
    ///
    /// # Errors
    ///
    /// When another daemon is running, the path is not a socket, or binding
    /// fails.
    pub(crate) fn bind_socket(&self, name: &str) -> io::Result<tokio::net::UnixListener> {
        let path = self.file(name);
        if let Ok(metadata) = fs::symlink_metadata(&path) {
            if !metadata.file_type().is_socket() {
                return Err(io::Error::other(format!(
                    "{} exists and is not a socket",
                    path.display()
                )));
            }
            if UnixStream::connect(&path).is_ok() {
                return Err(io::Error::other(
                    "another remote-coding daemon is running with this data directory",
                ));
            }
            fs::remove_file(&path)?;
        }
        let listener = tokio::net::UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }
}

fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    options.mode(0o600)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn creates_a_private_directory() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("a/b");
        DataDir::open(&path).unwrap();
        assert_eq!(mode(&path), 0o700);
    }

    #[test]
    fn refuses_a_directory_others_can_enter() {
        let root = tempfile::tempdir().unwrap();
        for open in [0o755, 0o750, 0o701] {
            fs::set_permissions(root.path(), fs::Permissions::from_mode(open)).unwrap();
            let error = DataDir::open(root.path()).unwrap_err();
            assert!(
                error.to_string().contains("open to other users"),
                "{open:o}: {error}"
            );
        }
    }

    #[test]
    fn refuses_a_file_where_the_directory_should_be() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("file");
        fs::write(&file, "").unwrap();
        assert!(DataDir::open(&file).is_err());
    }

    #[test]
    fn json_round_trips_with_private_files() {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let dir = DataDir::open(root.path()).unwrap();
        assert_eq!(dir.read_json::<Vec<u32>>("x.json").unwrap(), None);
        dir.write_json("x.json", &vec![1, 2]).unwrap();
        dir.write_json("x.json", &vec![3]).unwrap();
        assert_eq!(dir.read_json::<Vec<u32>>("x.json").unwrap(), Some(vec![3]));
        assert_eq!(mode(&dir.file("x.json")), 0o600);
        assert!(!dir.file(".x.json.tmp").exists());
    }

    #[test]
    fn a_corrupt_file_is_an_error_not_an_empty_state() {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let dir = DataDir::open(root.path()).unwrap();
        fs::write(dir.file("x.json"), "{broken").unwrap();
        assert!(dir.read_json::<Vec<u32>>("x.json").is_err());
    }

    #[test]
    fn appended_lines_accumulate_in_a_private_file() {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let dir = DataDir::open(root.path()).unwrap();
        dir.append_line("log", "one").unwrap();
        dir.append_line("log", "two").unwrap();
        assert_eq!(fs::read_to_string(dir.file("log")).unwrap(), "one\ntwo\n");
        assert_eq!(mode(&dir.file("log")), 0o600);
    }
}
