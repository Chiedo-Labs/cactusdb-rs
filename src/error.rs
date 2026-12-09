//! The one error type of the client.

use std::fmt;
use std::io;

use cactusdb_protocol::status::{Classification, classify};

/// Which wait ran out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimeoutKind {
    /// Opening a connection (TCP, TLS, handshake, logon) took longer than the connect timeout.
    Connect,
    /// No pooled connection became free within the acquire timeout.
    Acquire,
}

/// Everything that can go wrong. Match on the variant, or use [`Error::is_transient`] and
/// [`Error::is_client_error`] to decide whether to retry.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The connection string is not valid.
    InvalidUri(String),
    /// A builder option, a graph name or a query parameter is not valid.
    InvalidArgument(String),
    /// A socket error.
    Io(io::Error),
    /// TLS could not be set up or failed: a certificate that is not trusted, a plain connection to a
    /// TLS server (or the reverse), or TLS requested while the `rustls` feature is off.
    Tls(String),
    /// The Bolt version handshake failed.
    Handshake(String),
    /// The server sent something that is not valid Bolt, or in the wrong order.
    Protocol(String),
    /// The server refused the credentials.
    Auth {
        /// The Neo4j-style status code.
        code: String,
        /// The server's message.
        message: String,
    },
    /// The server rejected or failed a request.
    Server {
        /// The Neo4j-style status code, for example `Neo.ClientError.Statement.SyntaxError`.
        code: String,
        /// The server's message (not a stable string).
        message: String,
    },
    /// A wait ran out.
    Timeout(TimeoutKind),
    /// The client was closed.
    PoolClosed,
    /// A value could not be decoded or converted to the requested type.
    Decode(String),
}

impl Error {
    pub(crate) fn from_failure(code: String, message: String, during_logon: bool) -> Error {
        let auth = during_logon
            || code.ends_with("Security.Unauthorized")
            || code.ends_with("Security.AuthenticationRateLimit");
        if auth {
            Error::Auth { code, message }
        } else {
            Error::Server { code, message }
        }
    }

    /// The status code of a server failure, if this is one.
    pub fn code(&self) -> Option<&str> {
        match self {
            Error::Server { code, .. } | Error::Auth { code, .. } => Some(code),
            _ => None,
        }
    }

    /// `true` if the server says retrying may help (for example a snapshot that expired, a full
    /// write queue, or storage that is briefly unavailable). Other errors are not retried by
    /// default, because after an I/O error the outcome of a write is unknown.
    pub fn is_transient(&self) -> bool {
        matches!(self, Error::Server { code, .. } if classify(code) == Classification::Transient)
    }

    /// `true` if the request itself is wrong and sending it again will fail the same way.
    pub fn is_client_error(&self) -> bool {
        match self {
            Error::Server { code, .. } => classify(code) == Classification::Client,
            Error::Auth { .. }
            | Error::InvalidUri(_)
            | Error::InvalidArgument(_)
            | Error::Decode(_) => true,
            _ => false,
        }
    }

    /// `true` if the server itself failed (a `DatabaseError`).
    pub fn is_database_error(&self) -> bool {
        matches!(self, Error::Server { code, .. } if classify(code) == Classification::Database)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidUri(m) => write!(f, "invalid connection string: {m}"),
            Error::InvalidArgument(m) => write!(f, "invalid argument: {m}"),
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Tls(m) => write!(f, "TLS: {m}"),
            Error::Handshake(m) => write!(f, "Bolt handshake failed: {m}"),
            Error::Protocol(m) => write!(f, "protocol error: {m}"),
            Error::Auth { code, message } => write!(f, "authentication failed ({code}): {message}"),
            Error::Server { code, message } => write!(f, "{code}: {message}"),
            Error::Timeout(TimeoutKind::Connect) => {
                f.write_str("timed out connecting to the server")
            }
            Error::Timeout(TimeoutKind::Acquire) => {
                f.write_str("timed out waiting for a free connection in the pool")
            }
            Error::PoolClosed => f.write_str("the client is closed"),
            Error::Decode(m) => write!(f, "cannot decode value: {m}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// `Result` with the client's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;
