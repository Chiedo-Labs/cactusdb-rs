//! Transports: the thin layer that moves bytes. The blocking one lives here; the async one is in
//! [`crate::aio`]. Everything above them is shared (`session`, `stream`).

pub(crate) mod blocking;

use cactusdb_protocol::handshake::HandshakeError;

use crate::error::Error;

/// The largest message the client accepts from a server (a guard against a hostile peer, not a
/// limit anyone should meet).
pub(crate) const MAX_MESSAGE: usize = 128 << 20;

/// A handshake failure; the "server requires TLS" case is a TLS error that names the scheme.
pub(crate) fn handshake_error(e: HandshakeError) -> Error {
    if e.0.contains("requires TLS") {
        Error::Tls(e.0)
    } else {
        Error::Handshake(e.0)
    }
}

/// Refuses a Bolt version outside the range the client speaks.
pub(crate) fn check_minor(minor: u8) -> Result<(), Error> {
    if (cactusdb_protocol::MIN_MINOR..=cactusdb_protocol::MAX_MINOR).contains(&minor) {
        Ok(())
    } else {
        Err(Error::Handshake(format!(
            "the server chose Bolt 5.{minor}; this client speaks 5.{} to 5.{}",
            cactusdb_protocol::MIN_MINOR,
            cactusdb_protocol::MAX_MINOR
        )))
    }
}

/// A refused `LOGON none` says what to do: the usual cause is a server that needs a password.
pub(crate) fn logon_hint(e: Error, has_credentials: bool) -> Error {
    match e {
        Error::Auth { code, message } if !has_credentials => Error::Auth {
            code,
            message: format!(
                "{message} (no credentials were given: the server may require them, see \
                 ClientBuilder::credentials)"
            ),
        },
        other => other,
    }
}
