//! TLS configuration: the four ways to decide whether to trust a server.
//!
//! | Mode | Trusts |
//! |---|---|
//! | public roots (`cactus+s://`) | certificates that chain to the bundled Mozilla roots and match the host name |
//! | CA file (`cactus+s://` + [`ca_file`](crate::ClientBuilder::ca_file)) | certificates that chain to that file's CAs and match the host name |
//! | pinned (`?fingerprint=`) | exactly the certificate with that SHA-256 fingerprint, nothing else |
//! | accept any (`cactus+ssc://`) | any certificate: the connection is encrypted but the server is not authenticated |
//!
//! In every mode the handshake signature is verified against the certificate's key, so a peer that
//! does not hold the key of the certificate it presents is always refused.

use cactusdb_protocol::fingerprint::LEN;
use cactusdb_protocol::uri::Tls;

use crate::error::{Error, Result};

/// How the server certificate is judged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Trust {
    PublicRoots,
    CaFile(std::path::PathBuf),
    Pinned([u8; LEN]),
    AcceptAny,
}

impl Trust {
    /// The mode a connection string and the builder options ask for. A fingerprint always pins,
    /// even with `+ssc`: the stricter reading is never looser than what was asked.
    pub(crate) fn choose(
        tls: Tls,
        fingerprint: Option<[u8; LEN]>,
        ca_file: Option<std::path::PathBuf>,
    ) -> Result<Option<Trust>> {
        if tls == Tls::None {
            if fingerprint.is_some() || ca_file.is_some() {
                return Err(Error::InvalidArgument(
                    "a fingerprint or a CA file needs a TLS scheme: use cactus+s://".into(),
                ));
            }
            return Ok(None);
        }
        Ok(Some(match (fingerprint, ca_file, tls) {
            (Some(fp), None, _) => Trust::Pinned(fp),
            (Some(_), Some(_), _) => {
                return Err(Error::InvalidArgument(
                    "give either a fingerprint or a CA file, not both".into(),
                ));
            }
            (None, Some(_), Tls::SelfSigned) => {
                return Err(Error::InvalidArgument(
                    "a CA file contradicts cactus+ssc:// (which accepts any certificate): use cactus+s://"
                        .into(),
                ));
            }
            (None, Some(path), _) => Trust::CaFile(path),
            (None, None, Tls::SelfSigned) => Trust::AcceptAny,
            (None, None, _) => Trust::PublicRoots,
        }))
    }
}

/// What a connection needs to start TLS.
#[derive(Clone)]
pub(crate) struct TlsSetup {
    pub(crate) server_name: String,
    #[cfg(feature = "rustls")]
    pub(crate) config: std::sync::Arc<rustls::ClientConfig>,
}

impl std::fmt::Debug for TlsSetup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsSetup")
            .field("server_name", &self.server_name)
            .finish_non_exhaustive()
    }
}

#[cfg(not(feature = "rustls"))]
pub(crate) fn setup(_trust: Trust, _host: &str) -> Result<TlsSetup> {
    Err(Error::Tls(
        "TLS was requested (a +s or +ssc scheme) but the `rustls` feature of the cactusdb crate is \
         off: enable it, or connect with cactus:// to a server that accepts plain text"
            .into(),
    ))
}

#[cfg(feature = "rustls")]
pub(crate) use imp::{explain, setup};

#[cfg(feature = "rustls")]
mod imp {
    use std::sync::Arc;

    use cactusdb_protocol::fingerprint::LEN;
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
    use rustls_pki_types::pem::PemObject;

    use super::{TlsSetup, Trust};
    use crate::error::{Error, Result};

    fn tls_err(e: impl std::fmt::Display) -> Error {
        Error::Tls(e.to_string())
    }

    /// SHA-256 of a DER certificate.
    fn sha256(data: &[u8]) -> [u8; LEN] {
        let d = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, data);
        let mut out = [0u8; LEN];
        out.copy_from_slice(d.as_ref());
        out
    }

    /// The security-sensitive part: accepts the end-entity certificate only if it is the pinned
    /// one (`Some(pin)`), or any certificate (`None`, the `+ssc` mode). Handshake signatures are
    /// always checked with the provider's algorithms.
    #[derive(Debug)]
    pub(crate) struct PinVerifier {
        pin: Option<[u8; LEN]>,
        algs: WebPkiSupportedAlgorithms,
    }

    impl PinVerifier {
        pub(crate) fn new(pin: Option<[u8; LEN]>, algs: WebPkiSupportedAlgorithms) -> Self {
            PinVerifier { pin, algs }
        }
    }

    impl ServerCertVerifier for PinVerifier {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp: &[u8],
            _now: UnixTime,
        ) -> std::result::Result<ServerCertVerified, rustls::Error> {
            if let Some(pin) = &self.pin
                && sha256(end_entity.as_ref()) != *pin
            {
                return Err(rustls::Error::General(
                    "the server certificate does not match the pinned fingerprint".into(),
                ));
            }
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.algs.supported_schemes()
        }
    }

    fn provider() -> Arc<CryptoProvider> {
        Arc::new(rustls::crypto::aws_lc_rs::default_provider())
    }

    /// Builds the rustls configuration for `trust`; reads the CA file now, so a bad path fails at
    /// connect time of the client and not at the first query.
    pub(crate) fn setup(trust: Trust, host: &str) -> Result<TlsSetup> {
        let provider = provider();
        let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .map_err(tls_err)?;
        let config = match trust {
            Trust::PublicRoots => {
                let roots =
                    RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                builder.with_root_certificates(roots).with_no_client_auth()
            }
            Trust::CaFile(path) => {
                let mut roots = RootCertStore::empty();
                let mut n = 0;
                for cert in CertificateDer::pem_file_iter(&path).map_err(|e| {
                    Error::Tls(format!("cannot read the CA file {}: {e}", path.display()))
                })? {
                    let cert = cert.map_err(|e| {
                        Error::Tls(format!("invalid certificate in {}: {e}", path.display()))
                    })?;
                    roots.add(cert).map_err(tls_err)?;
                    n += 1;
                }
                if n == 0 {
                    return Err(Error::Tls(format!(
                        "{} contains no certificates",
                        path.display()
                    )));
                }
                builder.with_root_certificates(roots).with_no_client_auth()
            }
            Trust::Pinned(pin) => builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(PinVerifier::new(
                    Some(pin),
                    provider.signature_verification_algorithms,
                )))
                .with_no_client_auth(),
            Trust::AcceptAny => builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(PinVerifier::new(
                    None,
                    provider.signature_verification_algorithms,
                )))
                .with_no_client_auth(),
        };
        // Validate the name now; a bad host is an argument error, not a handshake failure.
        ServerName::try_from(host.to_owned()).map_err(|e| {
            Error::InvalidArgument(format!("`{host}` is not a valid server name: {e}"))
        })?;
        Ok(TlsSetup {
            server_name: host.to_owned(),
            config: Arc::new(config),
        })
    }

    /// Turns a failure of the TLS handshake into an error that says what to do about it.
    ///
    /// `err` is what the socket layer reported; rustls errors arrive wrapped in an `io::Error`.
    pub(crate) fn explain(err: &std::io::Error, authority: &str) -> Error {
        let rustls_err = err
            .get_ref()
            .and_then(|e| e.downcast_ref::<rustls::Error>());
        match rustls_err {
            Some(rustls::Error::InvalidCertificate(why)) => Error::Tls(format!(
                "the certificate of {authority} is not trusted ({why:?}). For a self-signed \
                 certificate use cactus+ssc://, or pin it with cactus+s://host?fingerprint=..., or \
                 trust its CA with ClientBuilder::ca_file"
            )),
            Some(rustls::Error::General(m)) if m.contains("pinned fingerprint") => {
                Error::Tls(format!("{authority}: {m}"))
            }
            Some(rustls::Error::AlertReceived(_))
            | Some(rustls::Error::InvalidMessage(_))
            | None => Error::Tls(format!(
                "the TLS handshake with {authority} failed ({err}). If the server does not use \
                     TLS (the cactuzdb/cactusdb:dev image), connect with cactus:// instead"
            )),
            Some(other) => Error::Tls(format!(
                "the TLS handshake with {authority} failed: {other}"
            )),
        }
    }
}
