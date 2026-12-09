//! Client options, shared by the blocking and the async builders.

use std::path::PathBuf;
use std::time::Duration;

use cactusdb_protocol::fingerprint;
use cactusdb_protocol::uri::ConnectionUri;

use crate::error::{Error, Result};
use crate::tls::{TlsSetup, Trust};

/// The user agent the client announces in `HELLO`.
pub(crate) const USER_AGENT: &str = concat!("cactusdb-rs/", env!("CARGO_PKG_VERSION"));

#[derive(Clone)]
pub(crate) struct Credentials {
    pub(crate) user: String,
    pub(crate) password: String,
}

/// Validated options.
#[derive(Clone)]
pub(crate) struct Config {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) graph: Option<String>,
    pub(crate) credentials: Option<Credentials>,
    pub(crate) tls: Option<TlsSetup>,
    pub(crate) pool_size: usize,
    pub(crate) connect_timeout: Duration,
    pub(crate) acquire_timeout: Duration,
    pub(crate) query_timeout: Option<Duration>,
    pub(crate) fetch_size: i64,
    pub(crate) idle_check: Duration,
    pub(crate) user_agent: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("graph", &self.graph)
            .field("user", &self.credentials.as_ref().map(|c| &c.user))
            .field("password", &self.credentials.as_ref().map(|_| "<redacted>"))
            .field("tls", &self.tls)
            .field("pool_size", &self.pool_size)
            .finish_non_exhaustive()
    }
}

impl Config {
    pub(crate) fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// The options both builders collect.
#[derive(Clone, Debug)]
pub(crate) struct Options {
    pub(crate) uri: Option<String>,
    pub(crate) credentials: Option<(String, String)>,
    pub(crate) graph: Option<String>,
    pub(crate) ca_file: Option<PathBuf>,
    pub(crate) fingerprint: Option<String>,
    pub(crate) pool_size: usize,
    pub(crate) connect_timeout: Duration,
    pub(crate) acquire_timeout: Duration,
    pub(crate) query_timeout: Option<Duration>,
    pub(crate) fetch_size: usize,
    pub(crate) idle_check: Duration,
    pub(crate) user_agent: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            uri: None,
            credentials: None,
            graph: None,
            ca_file: None,
            fingerprint: None,
            pool_size: 4,
            connect_timeout: Duration::from_secs(10),
            acquire_timeout: Duration::from_secs(30),
            query_timeout: None,
            fetch_size: 1000,
            idle_check: Duration::from_secs(30),
            user_agent: None,
        }
    }
}

fn nonzero(d: Duration, what: &str) -> Result<()> {
    if d.is_zero() {
        Err(Error::InvalidArgument(format!(
            "the {what} must be greater than zero"
        )))
    } else {
        Ok(())
    }
}

impl Options {
    pub(crate) fn finish(self) -> Result<Config> {
        let Some(text) = &self.uri else {
            return Err(Error::InvalidUri(
                "no connection string: call .uri(\"cactus://localhost:7687\")".into(),
            ));
        };
        let uri = ConnectionUri::parse(text).map_err(|e| Error::InvalidUri(e.to_string()))?;
        if self.pool_size == 0 {
            return Err(Error::InvalidArgument(
                "the pool size must be at least 1".into(),
            ));
        }
        if self.fetch_size == 0 || i64::try_from(self.fetch_size).is_err() {
            return Err(Error::InvalidArgument(
                "the fetch size must be at least 1".into(),
            ));
        }
        nonzero(self.connect_timeout, "connect timeout")?;
        nonzero(self.acquire_timeout, "acquire timeout")?;
        if let Some(t) = self.query_timeout {
            nonzero(t, "query timeout")?;
        }
        // Credentials from the builder win over the connection string.
        let credentials = match (self.credentials, uri.user, uri.password) {
            (Some((user, password)), _, _) => Some((user, password)),
            (None, Some(user), Some(password)) => Some((user, password)),
            (None, Some(_), None) => {
                return Err(Error::InvalidUri(
                    "the connection string has a user name but no password".into(),
                ));
            }
            (None, None, _) => None,
        }
        .map(|(user, password)| Credentials { user, password });
        let pin = match self.fingerprint.as_deref().or(uri.fingerprint.as_deref()) {
            Some(fp) => Some(
                fingerprint::parse(fp)
                    .map_err(|e| Error::InvalidArgument(format!("fingerprint `{fp}`: {e}")))?,
            ),
            None => None,
        };
        let trust = Trust::choose(uri.tls, pin, self.ca_file)?;
        let tls = match trust {
            Some(t) => Some(crate::tls::setup(t, &uri.host)?),
            None => None,
        };
        Ok(Config {
            host: uri.host,
            port: uri.port,
            graph: self.graph.or(uri.graph),
            credentials,
            tls,
            pool_size: self.pool_size,
            connect_timeout: self.connect_timeout,
            acquire_timeout: self.acquire_timeout,
            query_timeout: self.query_timeout,
            fetch_size: self.fetch_size as i64,
            idle_check: self.idle_check,
            user_agent: match self.user_agent {
                Some(a) => format!("{a} {USER_AGENT}"),
                None => USER_AGENT.to_string(),
            },
        })
    }
}

/// Generates the option setters of a builder that wraps an [`Options`] in a field `opts`.
macro_rules! builder_setters {
    () => {
        /// The connection string: `cactus://host:7687` (plain text), `cactus+ssc://host:7687` (TLS,
        /// any certificate), `cactus+s://host:7687?fingerprint=AA:BB:...` (TLS, pinned certificate).
        /// `bolt` and `neo4j` spell the same schemes. A graph can follow the port: `.../social`.
        pub fn uri(mut self, uri: impl Into<String>) -> Self {
            self.opts.uri = Some(uri.into());
            self
        }

        /// The user name and password. They win over credentials in the connection string, which
        /// ends up in logs and shell history more easily. Without credentials the client logs on
        /// with the `none` scheme, which only a server with authentication off accepts.
        pub fn credentials(mut self, user: impl Into<String>, password: impl Into<String>) -> Self {
            self.opts.credentials = Some((user.into(), password.into()));
            self
        }

        /// The graph [`default_graph`](Self::build) uses (the path of the connection string does
        /// the same). Without one, the server's default graph is used.
        pub fn graph(mut self, name: impl Into<String>) -> Self {
            self.opts.graph = Some(name.into());
            self
        }

        /// Trusts the certificate authorities in this PEM file instead of the bundled public roots
        /// (`cactus+s://` only).
        pub fn ca_file(mut self, path: impl Into<std::path::PathBuf>) -> Self {
            self.opts.ca_file = Some(path.into());
            self
        }

        /// Trusts exactly the certificate with this SHA-256 fingerprint (64 hex digits, colons
        /// allowed). The server logs its fingerprint at start. Same as `?fingerprint=` in the string.
        pub fn fingerprint(mut self, fingerprint: impl Into<String>) -> Self {
            self.opts.fingerprint = Some(fingerprint.into());
            self
        }

        /// The most connections open at once (default 4). A query, a transaction and an unfinished
        /// result each hold one.
        pub fn pool_size(mut self, n: usize) -> Self {
            self.opts.pool_size = n;
            self
        }

        /// How long opening a connection may take, TLS and logon included (default 10 s).
        pub fn connect_timeout(mut self, d: std::time::Duration) -> Self {
            self.opts.connect_timeout = d;
            self
        }

        /// How long to wait for a free connection when all are busy (default 30 s).
        pub fn acquire_timeout(mut self, d: std::time::Duration) -> Self {
            self.opts.acquire_timeout = d;
            self
        }

        /// A time limit the server enforces on every query and transaction that sets none of its
        /// own (default: none).
        pub fn query_timeout(mut self, d: std::time::Duration) -> Self {
            self.opts.query_timeout = Some(d);
            self
        }

        /// How many rows are requested from the server at a time (default 1000).
        pub fn fetch_size(mut self, n: usize) -> Self {
            self.opts.fetch_size = n;
            self
        }

        /// How long a pooled connection may sit unused before it is checked with `RESET` when it is
        /// next needed (default 30 s). The check also finds connections the server closed meanwhile.
        pub fn idle_check(mut self, d: std::time::Duration) -> Self {
            self.opts.idle_check = d;
            self
        }

        /// Your application's name, sent in `HELLO` ahead of `cactusdb-rs/<version>`.
        pub fn user_agent(mut self, agent: impl Into<String>) -> Self {
            self.opts.user_agent = Some(agent.into());
            self
        }
    };
}
pub(crate) use builder_setters;

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(uri: &str) -> Options {
        Options {
            uri: Some(uri.into()),
            ..Options::default()
        }
    }

    #[test]
    fn defaults_follow_the_design() {
        let c = opts("cactus://localhost").finish().unwrap();
        assert_eq!(
            (c.host.as_str(), c.port, c.pool_size, c.fetch_size),
            ("localhost", 7687, 4, 1000)
        );
        assert_eq!(c.acquire_timeout.as_secs(), 30);
        assert_eq!(c.connect_timeout.as_secs(), 10);
        assert!(c.query_timeout.is_none() && c.tls.is_none() && c.credentials.is_none());
        assert_eq!(
            c.user_agent,
            format!("cactusdb-rs/{}", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn builder_credentials_win_over_the_uri() {
        let mut o = opts("cactus://alice:pw@localhost/social");
        let c = o.clone().finish().unwrap();
        assert_eq!(c.credentials.as_ref().unwrap().user, "alice");
        assert_eq!(c.graph.as_deref(), Some("social"));
        o.credentials = Some(("bob".into(), "x".into()));
        assert_eq!(o.finish().unwrap().credentials.unwrap().user, "bob");
    }

    #[test]
    fn invalid_options_are_refused() {
        assert!(matches!(
            Options::default().finish(),
            Err(Error::InvalidUri(_))
        ));
        assert!(matches!(
            opts("http://x").finish(),
            Err(Error::InvalidUri(_))
        ));
        assert!(matches!(
            opts("cactus://alice@h").finish(),
            Err(Error::InvalidUri(_))
        ));
        let mut o = opts("cactus://h");
        o.pool_size = 0;
        assert!(matches!(o.finish(), Err(Error::InvalidArgument(_))));
        let mut o = opts("cactus://h");
        o.fingerprint = Some("AA".into());
        assert!(
            matches!(o.finish(), Err(Error::InvalidArgument(_))),
            "bad or misplaced fingerprint"
        );
        let mut o = opts("cactus://h");
        o.ca_file = Some("/x".into());
        assert!(
            matches!(o.finish(), Err(Error::InvalidArgument(_))),
            "CA file on a plain connection"
        );
    }

    #[test]
    fn trust_modes() {
        let fp = [7u8; 32];
        assert_eq!(
            Trust::choose(cactusdb_protocol::uri::Tls::None, None, None).unwrap(),
            None
        );
        use cactusdb_protocol::uri::Tls;
        assert_eq!(
            Trust::choose(Tls::Verified, None, None).unwrap(),
            Some(Trust::PublicRoots)
        );
        assert_eq!(
            Trust::choose(Tls::SelfSigned, None, None).unwrap(),
            Some(Trust::AcceptAny)
        );
        assert_eq!(
            Trust::choose(Tls::Verified, Some(fp), None).unwrap(),
            Some(Trust::Pinned(fp))
        );
        assert_eq!(
            Trust::choose(Tls::SelfSigned, Some(fp), None).unwrap(),
            Some(Trust::Pinned(fp)),
            "a pin is never loosened by +ssc"
        );
        assert!(Trust::choose(Tls::SelfSigned, None, Some("/ca".into())).is_err());
        assert!(Trust::choose(Tls::Verified, Some(fp), Some("/ca".into())).is_err());
    }
}
