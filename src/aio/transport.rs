//! The async transport: tokio sockets, with `tokio-rustls` on top for TLS.

use std::io;
use std::time::{Duration, Instant};

use cactusdb_protocol::framing::MessageReader;
use cactusdb_protocol::handshake::{ClientHandshake, ClientStep};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::config::Config;
use crate::error::{Error, Result, TimeoutKind};
use crate::session::{Event, Expect, Session};
use crate::transport::{MAX_MESSAGE, check_minor, handshake_error};

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// One Bolt connection.
pub(crate) struct Conn {
    io: Box<dyn Io>,
    reader: MessageReader,
    pub(crate) session: Session,
    buf: Vec<u8>,
    /// The stream is unusable: never return it to the pool.
    pub(crate) broken: bool,
    /// The connection must be `RESET` before it is used again.
    pub(crate) needs_reset: bool,
    /// A write is (or was, if its future was dropped) in progress: the stream may hold half a
    /// frame, so the connection can only be closed.
    pub(crate) writing: bool,
    pub(crate) last_used: Instant,
}

impl std::fmt::Debug for Conn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conn")
            .field("session", &self.session)
            .field("broken", &self.broken)
            .finish()
    }
}

impl Conn {
    /// Connects, negotiates Bolt, says `HELLO` and `LOGON`; falls back to the legacy handshake
    /// form on a fresh connection if the server does not understand the manifest.
    pub(crate) async fn connect(cfg: &Config) -> Result<Conn> {
        match Self::connect_with(cfg, true).await {
            Err(Error::Handshake(_)) => Self::connect_with(cfg, false).await,
            r => r,
        }
    }

    async fn connect_with(cfg: &Config, manifest: bool) -> Result<Conn> {
        match tokio::time::timeout(cfg.connect_timeout, Self::open(cfg, manifest)).await {
            Ok(r) => r,
            Err(_) => Err(Error::Timeout(TimeoutKind::Connect)),
        }
    }

    async fn open(cfg: &Config, manifest: bool) -> Result<Conn> {
        let tcp = TcpStream::connect((cfg.host.as_str(), cfg.port))
            .await
            .map_err(|e| {
                Error::Io(io::Error::new(
                    e.kind(),
                    format!("cannot connect to {}: {e}", cfg.authority()),
                ))
            })?;
        tcp.set_nodelay(true)?;
        let io: Box<dyn Io> = match &cfg.tls {
            None => Box::new(tcp),
            #[cfg(feature = "rustls")]
            Some(t) => {
                let name = rustls::pki_types::ServerName::try_from(t.server_name.clone())
                    .map_err(|e| Error::InvalidArgument(format!("server name: {e}")))?;
                let connector = tokio_rustls::TlsConnector::from(t.config.clone());
                let stream = connector
                    .connect(name, tcp)
                    .await
                    .map_err(|e| crate::tls::explain(&e, &cfg.authority()))?;
                Box::new(stream)
            }
            #[cfg(not(feature = "rustls"))]
            Some(_) => unreachable!("a TLS setup cannot exist without the rustls feature"),
        };
        let mut conn = Conn {
            io,
            reader: MessageReader::new(),
            session: Session::new(),
            buf: vec![0; 16 * 1024],
            broken: false,
            needs_reset: false,
            writing: false,
            last_used: Instant::now(),
        };
        conn.start(cfg, manifest).await?;
        Ok(conn)
    }

    async fn start(&mut self, cfg: &Config, manifest: bool) -> Result<()> {
        let minor = self.bolt_handshake(cfg, manifest).await?;
        check_minor(minor)?;
        let mut bytes = self.session.hello(&cfg.user_agent);
        bytes.extend(
            self.session.logon(
                cfg.credentials
                    .as_ref()
                    .map(|c| (c.user.as_str(), c.password.as_str())),
            ),
        );
        self.send(&bytes).await?;
        for _ in 0..2 {
            match self.read_event().await? {
                Event::Hello(_) | Event::Logon => {}
                other => {
                    self.broken = true;
                    let err = other.into_error().unwrap_or_else(|| {
                        Error::Protocol("unexpected answer to HELLO or LOGON".into())
                    });
                    return Err(crate::transport::logon_hint(err, cfg.credentials.is_some()));
                }
            }
        }
        Ok(())
    }

    async fn bolt_handshake(&mut self, cfg: &Config, manifest: bool) -> Result<u8> {
        let mut hs = ClientHandshake::new(cactusdb_protocol::MAX_MINOR, manifest);
        self.io.write_all(&hs.request()).await?;
        self.io.flush().await?;
        let mut buf = [0u8; 64];
        loop {
            let n = self.io.read(&mut buf).await?;
            if n == 0 {
                self.broken = true;
                return Err(if cfg.tls.is_some() {
                    Error::Tls(format!(
                        "{} closed the connection during the handshake. If it does not use TLS \
                         (the cactusdb/cactusdb:dev image), connect with cactus://",
                        cfg.authority()
                    ))
                } else {
                    Error::Handshake("the server closed the connection during the handshake".into())
                });
            }
            match hs.feed(&buf[..n]).map_err(handshake_error)? {
                ClientStep::NeedMore => {}
                ClientStep::Done { minor } => return Ok(minor),
                ClientStep::SendAndDone { bytes, minor } => {
                    self.io.write_all(&bytes).await?;
                    self.io.flush().await?;
                    return Ok(minor);
                }
            }
        }
    }

    /// Writes framed request bytes. Not cancel safe by itself, so it raises `writing` first: if
    /// the future is dropped before the write finishes, the flag stays up and the connection is
    /// closed instead of reused. Callers build the request and call this in the same poll, so the
    /// session never owes an answer for bytes that were not even started.
    pub(crate) async fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.writing = true;
        let r = async {
            self.io.write_all(bytes).await?;
            self.io.flush().await
        }
        .await;
        match r {
            Ok(()) => {
                self.writing = false;
                Ok(())
            }
            Err(e) => {
                self.broken = true;
                Err(Error::Io(e))
            }
        }
    }

    /// Reads the next server message. Cancel safe: bytes that were read are in the reader.
    pub(crate) async fn read_event(&mut self) -> Result<Event> {
        loop {
            match self.reader.next_message(MAX_MESSAGE) {
                Ok(Some(m)) => {
                    return self
                        .session
                        .on_message(&m)
                        .inspect_err(|_| self.broken = true);
                }
                Ok(None) => {}
                Err(e) => {
                    self.broken = true;
                    return Err(Error::Protocol(e.to_string()));
                }
            }
            match self.io.read(&mut self.buf).await {
                Ok(0) => {
                    self.broken = true;
                    return Err(Error::Io(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the server closed the connection",
                    )));
                }
                Ok(n) => self.reader.push(&self.buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    self.broken = true;
                    return Err(Error::Io(e));
                }
            }
        }
    }

    /// Sends one request and reads its single answer.
    pub(crate) async fn request(&mut self, bytes: &[u8]) -> Result<Event> {
        self.send(bytes).await?;
        self.read_event().await
    }

    /// `RESET`: discards whatever is owed, rolls back, clears the failed state.
    pub(crate) async fn reset(&mut self) -> Result<()> {
        let bytes = self.session.reset();
        self.send(&bytes).await?;
        let mut ok = false;
        while self.session.owed() > 0 {
            match self.read_event().await? {
                Event::Reset => ok = true,
                Event::Failure {
                    expect: Expect::Reset,
                    ..
                } => break,
                _ => {}
            }
        }
        if ok {
            self.needs_reset = false;
            Ok(())
        } else {
            self.broken = true;
            Err(Error::Protocol("the server refused RESET".into()))
        }
    }

    /// `RESET` with a deadline, for a connection that has been idle or was abandoned.
    pub(crate) async fn validate(&mut self, limit: Duration) -> Result<()> {
        match tokio::time::timeout(limit, self.reset()).await {
            Ok(r) => r,
            Err(_) => {
                self.broken = true;
                Err(Error::Timeout(TimeoutKind::Connect))
            }
        }
    }

    /// Brings a connection that an abandoned result left owing answers back to "idle in its
    /// transaction": reads what is owed and discards an open result.
    pub(crate) async fn settle(&mut self) -> Result<()> {
        while self.session.owed() > 0 {
            self.read_event().await?;
        }
        if self.session.streaming() && !self.session.failed() {
            let bytes = self.session.discard();
            self.send(&bytes).await?;
            while self.session.owed() > 0 {
                self.read_event().await?;
            }
        }
        Ok(())
    }

    /// Says goodbye (best effort) and closes.
    pub(crate) async fn close(mut self) {
        if self.broken || self.writing {
            return;
        }
        let bytes = self.session.goodbye();
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            self.io.write_all(&bytes).await?;
            self.io.flush().await?;
            self.io.shutdown().await
        })
        .await;
    }
}
