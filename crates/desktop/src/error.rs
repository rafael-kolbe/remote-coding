//! The one error type of the crate. Its messages reach Claude as tool
//! results, so each says what went wrong in terms Claude can act on.

/// Result of every fallible call in this crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Why a desktop operation failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// No X server could be reached (no `$DISPLAY`, or it refused us).
    #[error("cannot connect to the X server: {0}")]
    Connect(#[from] x11rb::errors::ConnectError),

    /// The X connection broke or a request failed.
    #[error("X11 request failed: {0}")]
    X11(String),

    /// The desktop works in a way this implementation does not handle.
    #[error("unsupported desktop: {0}")]
    Unsupported(String),

    /// The caller asked for something that does not exist or is not valid
    /// (a window id that is gone, a point off the screen, a bad key name).
    #[error("{0}")]
    Invalid(String),

    /// A program could not be started.
    #[error("cannot start {program}: {source}")]
    Launch {
        /// The program that was being started.
        program: String,
        /// Why the system refused.
        source: std::io::Error,
    },

    /// Encoding a frame as an image file failed: what the encoder said.
    #[error("cannot encode the image: {0}")]
    Encode(String),
}

impl Error {
    /// Shorthand for [`Error::Invalid`].
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
}

impl From<x11rb::errors::ConnectionError> for Error {
    fn from(error: x11rb::errors::ConnectionError) -> Self {
        Self::X11(error.to_string())
    }
}

impl From<x11rb::errors::ReplyError> for Error {
    fn from(error: x11rb::errors::ReplyError) -> Self {
        Self::X11(error.to_string())
    }
}

impl From<x11rb::errors::ReplyOrIdError> for Error {
    fn from(error: x11rb::errors::ReplyOrIdError) -> Self {
        Self::X11(error.to_string())
    }
}

impl From<x11rb::errors::ParseError> for Error {
    fn from(error: x11rb::errors::ParseError) -> Self {
        Self::X11(error.to_string())
    }
}
