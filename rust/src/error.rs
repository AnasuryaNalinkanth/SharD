//! One error type for the whole app. The variants mirror the Python
//! exception classes, so the HTTP layer can answer with the same status
//! codes and messages the React app already handles.

use std::fmt;

#[derive(Debug)]
pub enum Error {
    // --- storage (StorageError and subclasses) ---
    /// May succeed on retry: timeouts, rate limits, 5xx.
    Transient(String),
    Storage(String),
    ObjectNotFound(String),
    TooLarge(String),
    /// Wrong bot token, or the bot lacks access.
    Auth(String),
    /// A share link's webhook or message is gone.
    LinkGone(String),
    // --- integrity (IntegrityError and subclasses) ---
    Manifest(String),
    MissingKey(String),
    ChunkMissing(String),
    ChunkCorrupt(String),
    Integrity(String),
    // --- library ---
    UnknownFile(String),
    UnknownFolder(String),
    Folder(String),
    UnknownAlbum(String),
    /// A KeyError the API answers with 404 (unknown share, sync folder...).
    NotFound(String),
    /// A ValueError (bad input), answered with 400.
    Invalid(String),
    /// Something the user can fix (SharingError, SyncError, KeyChangeError), 400.
    User(String),
    DiskSpace(String),
    NotSignedIn,
    OAuth(String),
    /// A share link needs a password ("password") or is for someone else ("person").
    LinkLocked { needs: &'static str, message: String },
    Update(String),
    /// The antivirus calls a finished download malware: the person decides.
    Flagged(String),
    Cancelled,
    Stopping,
    Io(std::io::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn is_storage(&self) -> bool {
        matches!(
            self,
            Error::Transient(_)
                | Error::Storage(_)
                | Error::ObjectNotFound(_)
                | Error::TooLarge(_)
                | Error::Auth(_)
                | Error::LinkGone(_)
        )
    }

    pub fn is_integrity(&self) -> bool {
        matches!(
            self,
            Error::Manifest(_) | Error::MissingKey(_) | Error::ChunkMissing(_) | Error::ChunkCorrupt(_) | Error::Integrity(_)
        )
    }

    pub fn is_transient(&self) -> bool {
        matches!(self, Error::Transient(_))
    }

    pub fn message(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Error::*;
        match self {
            Transient(m) | Storage(m) | ObjectNotFound(m) | TooLarge(m) | Auth(m) | LinkGone(m) | Manifest(m)
            | MissingKey(m) | ChunkMissing(m) | ChunkCorrupt(m) | Integrity(m) | UnknownFile(m) | UnknownFolder(m)
            | Folder(m) | UnknownAlbum(m) | NotFound(m) | Invalid(m) | User(m) | DiskSpace(m) | OAuth(m)
            | Update(m) | Flagged(m) => f.write_str(m),
            LinkLocked { message, .. } => f.write_str(message),
            NotSignedIn => f.write_str("Sign in with Discord first"),
            Cancelled => f.write_str("Cancelled"),
            Stopping => f.write_str("SharD is closing"),
            Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Invalid(format!("Bad JSON: {e}"))
    }
}

/// `Err(Error::Invalid(...))` shorthand.
pub fn invalid<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(msg.into()))
}

pub fn user<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::User(msg.into()))
}
