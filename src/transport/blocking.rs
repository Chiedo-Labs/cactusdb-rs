//! The blocking transport: `std::net::TcpStream`, with `rustls::StreamOwned` on top for TLS.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use cactusdb_protocol::framing::MessageReader;
use cactusdb_protocol::handshake::{ClientHandshake, ClientStep};

use super::{MAX_MESSAGE, check_minor, handshake_error};
use crate::config::Config;
use crate::error::{Error, Result, TimeoutKind};
use crate::session::{Event, Expect, Session};

enum Io {
    Plain(TcpStream),
    #[cfg(feature = "rustls")]
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Io {
    fn tcp(&self) -> &TcpStream {
        match self {
            Io::Plain(s) => s,
            #[cfg(feature = "rustls")]
            Io::Tls(s) => &s.sock,
        }
    }
}

impl Read for Io {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self {
            Io::Plain(s) => s.read(b),
            #[cfg(feature = "rustls")]
            Io::Tls(s) => s.read(b),
        }
    }
}

impl Write for Io {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self {
            Io::Plain(s) => s.write(b),
            #[cfg(feature = "rustls")]
            Io::Tls(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Io::Plain(s) => s.flush(),
            #[cfg(feature = "rustls")]
            Io::Tls(s) => s.flush(),
        }
    }
}

/// One Bolt connection.
pub(crate) struct Conn {
    io: Io,
    reader: MessageReader,
    pub(crate) session: Session,
    buf: Vec<u8>,
    /// The stream is unusable (an I/O or protocol error): never return it to the pool.
    pub(crate) broken: bool,
    /// The connection must be `RESET` before it is used again.
    pub(crate) needs_reset: bool,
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

fn timed_out(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

fn open_tcp(cfg: &Config, deadline: Instant) -> Result<TcpStream> {
    let addrs = (cfg.host.as_str(), cfg.port).to_socket_addrs()?;
    let mut last: Option<io::Error> = None;
    for addr in addrs {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Error::Timeout(TimeoutKind::Connect));
        }
        match TcpStream::connect_timeout(&addr, left) {
            Ok(s) => return Ok(s),
            Err(e) if timed_out(&e) => last = Some(e),
            Err(e) => last = Some(e),
        }
    }
    match last {
        Some(e) if timed_out(&e) => Err(Error::Timeout(TimeoutKind::Connect)),
        Some(e) => Err(Error::Io(io::Error::new(
            e.kind(),
            format!("cannot connect to {}: {e}", cfg.authority()),
        ))),
        None => Err(Error::Io(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} did not resolve to any address", cfg.authority()),
        ))),
    }
}

impl Conn {
    /// Connects, negotiates Bolt, says `HELLO` and `LOGON`. Tries the manifest handshake first and,
    /// if the server does not understand it, the legacy form on a fresh connection.
    pub(crate) fn connect(cfg: &Config) -> Result<Conn> {
        match Self::connect_with(cfg, true) {
            Err(Error::Handshake(_)) => Self::connect_with(cfg, false),
            r => r,
        }
    }

    fn connect_with(cfg: &Config, manifest: bool) -> Result<Conn> {
        let deadline = Instant::now() + cfg.connect_timeout;
        let tcp = open_tcp(cfg, deadline)?;
        tcp.set_nodelay(true)?;
        let io = match &cfg.tls {
            None => Io::Plain(tcp),
            #[cfg(feature = "rustls")]
            Some(t) => {
                let name = rustls::pki_types::ServerName::try_from(t.server_name.clone())
                    .map_err(|e| Error::InvalidArgument(format!("server name: {e}")))?;
                let conn = rustls::ClientConnection::new(t.config.clone(), name)
                    .map_err(|e| Error::Tls(e.to_string()))?;
                Io::Tls(Box::new(rustls::StreamOwned::new(conn, tcp)))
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
            last_used: Instant::now(),
        };
        let left = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        conn.set_timeouts(Some(left))?;
        let result = conn.start(cfg, manifest);
        conn.set_timeouts(None)?;
        match result {
            Ok(()) => Ok(conn),
            Err(Error::Io(e)) if timed_out(&e) => Err(Error::Timeout(TimeoutKind::Connect)),
            Err(e) => Err(e),
        }
    }

    fn set_timeouts(&self, t: Option<Duration>) -> Result<()> {
        let tcp = self.io.tcp();
        tcp.set_read_timeout(t)?;
        tcp.set_write_timeout(t)?;
        Ok(())
    }

    fn start(&mut self, cfg: &Config, manifest: bool) -> Result<()> {
        let minor = self.bolt_handshake(cfg, manifest)?;
        check_minor(minor)?;
        let mut bytes = self.session.hello(&cfg.user_agent);
        bytes.extend(
            self.session.logon(
                cfg.credentials
                    .as_ref()
                    .map(|c| (c.user.as_str(), c.password.as_str())),
            ),
        );
        self.send(&bytes)?;
        for _ in 0..2 {
            match self.read_event()? {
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

    /// The version handshake. A TLS failure surfaces here, on the first byte written or read.
    fn bolt_handshake(&mut self, cfg: &Config, manifest: bool) -> Result<u8> {
        let io_err = |e: io::Error| -> Error {
            if timed_out(&e) {
                return Error::Io(e);
            }
            #[cfg(feature = "rustls")]
            if cfg.tls.is_some() {
                return crate::tls::explain(&e, &cfg.authority());
            }
            Error::Io(e)
        };
        let mut hs = ClientHandshake::new(cactusdb_protocol::MAX_MINOR, manifest);
        self.io
            .write_all(&hs.request())
            .and_then(|()| self.io.flush())
            .map_err(io_err)?;
        let mut buf = [0u8; 64];
        loop {
            let n = loop {
                match self.io.read(&mut buf) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    r => break r.map_err(io_err)?,
                }
            };
            if n == 0 {
                self.broken = true;
                return Err(if cfg.tls.is_some() {
                    Error::Tls(format!(
                        "{} closed the connection during the handshake. If it does not use TLS \
                         (the cactuzdb/cactusdb:dev image), connect with cactus://",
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
                    self.io
                        .write_all(&bytes)
                        .and_then(|()| self.io.flush())
                        .map_err(io_err)?;
                    return Ok(minor);
                }
            }
        }
    }

    /// Writes framed request bytes.
    pub(crate) fn send(&mut self, bytes: &[u8]) -> Result<()> {
        match self.io.write_all(bytes).and_then(|()| self.io.flush()) {
            Ok(()) => Ok(()),
            Err(e) => {
                self.broken = true;
                Err(Error::Io(e))
            }
        }
    }

    /// Reads the next server message.
    pub(crate) fn read_event(&mut self) -> Result<Event> {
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
            match self.io.read(&mut self.buf) {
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

    /// Sends one request and reads its single answer (not for results: they stream).
    pub(crate) fn request(&mut self, bytes: &[u8]) -> Result<Event> {
        self.send(bytes)?;
        self.read_event()
    }

    /// `RESET`: discards whatever is owed, rolls back, clears the failed state.
    pub(crate) fn reset(&mut self) -> Result<()> {
        let bytes = self.session.reset();
        self.send(&bytes)?;
        let mut ok = false;
        while self.session.owed() > 0 {
            match self.read_event()? {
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

    /// `RESET` with a read deadline, for validating a connection that has been idle.
    pub(crate) fn validate(&mut self, limit: Duration) -> Result<()> {
        self.set_timeouts(Some(limit))?;
        let r = self.reset();
        if !self.broken {
            self.set_timeouts(None)?;
        }
        r
    }

    /// Drops the connection gracefully.
    fn close(&mut self) {
        if self.broken {
            return;
        }
        let bytes = self.session.goodbye();
        let _ = self.set_timeouts(Some(Duration::from_secs(1)));
        let _ = self.io.write_all(&bytes).and_then(|()| self.io.flush());
        let _ = self.io.tcp().shutdown(std::net::Shutdown::Both);
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.close();
    }
}
