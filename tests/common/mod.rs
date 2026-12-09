//! A scriptable Bolt server for offline tests. It speaks enough of Bolt 5.4 to 5.8 to exercise the
//! client over real sockets (and TLS): the state machine of the protocol, with the answers decided
//! by the text of the query.
//!
//! | Query | Answer |
//! |---|---|
//! | `ROWS n` | `n` rows in column `i` (1..=n), then a summary |
//! | `WRITE` | no rows; counters say one node was created |
//! | `FAIL` | `RUN` fails with a syntax error |
//! | `FAILPULL` | `RUN` succeeds, the first `PULL` fails with a transient error |
//! | `SLOW` | like `ROWS 1`, but `RUN` is answered after 300 ms |
//! | `ECHO` | one row: the parameter `p`, and the `db`, `mode` and `tx_timeout` of the request |
#![allow(dead_code, unreachable_pub)]

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cactusdb_protocol::framing::{MessageReader, frame};
use cactusdb_protocol::handshake::{Negotiation, server_handshake};
use cactusdb_protocol::message::{self, Request, tag};
use cactusdb_protocol::metadata::{PullSuccess, RunSuccess};
use cactusdb_protocol::packstream::Pack;

#[derive(Clone, Default)]
pub struct Options {
    /// Require `LOGON` with user `admin` and this password.
    pub password: Option<String>,
    /// Serve TLS with this configuration.
    pub tls: Option<Arc<rustls::ServerConfig>>,
    /// Behave like a server that only knows the legacy handshake (hangs up on a manifest).
    pub legacy_only: bool,
}

pub struct Mock {
    pub addr: SocketAddr,
    pub log: Arc<Mutex<Vec<String>>>,
    pub accepted: Arc<AtomicUsize>,
    socks: Arc<Mutex<Vec<TcpStream>>>,
}

impl Mock {
    pub fn start() -> Mock {
        Mock::with(Options::default())
    }

    pub fn with(opts: Options) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let accepted = Arc::new(AtomicUsize::new(0));
        let socks = Arc::new(Mutex::new(Vec::new()));
        {
            let (log, accepted, socks) = (log.clone(), accepted.clone(), socks.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { return };
                    accepted.fetch_add(1, Ordering::SeqCst);
                    socks.lock().unwrap().push(stream.try_clone().unwrap());
                    let (opts, log) = (opts.clone(), log.clone());
                    std::thread::spawn(move || {
                        let closer = stream.try_clone().unwrap();
                        let _ = serve(stream, opts, log);
                        // the kill list holds another handle: hang up explicitly, as a server does
                        let _ = closer.shutdown(Shutdown::Both);
                    });
                }
            });
        }
        Mock {
            addr,
            log,
            accepted,
            socks,
        }
    }

    pub fn uri(&self) -> String {
        format!("cactus://{}", self.addr)
    }

    pub fn authority(&self) -> String {
        self.addr.to_string()
    }

    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    pub fn count(&self, prefix: &str) -> usize {
        self.log().iter().filter(|l| l.starts_with(prefix)).count()
    }

    pub fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    /// Closes every connection from the server's side.
    pub fn kill_connections(&self) {
        for s in self.socks.lock().unwrap().drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    /// Waits until the log has an entry starting with `prefix` (the server thread is asynchronous
    /// to the client for messages that have no answer, like GOODBYE).
    pub fn wait_for(&self, prefix: &str) -> bool {
        for _ in 0..100 {
            if self.count(prefix) > 0 {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }
}

fn send<S: Write>(s: &mut S, tag: u8, fields: Vec<Pack>) -> std::io::Result<()> {
    let mut out = Vec::new();
    frame(&message::encode(tag, fields), &mut out);
    s.write_all(&out)?;
    s.flush()
}

fn success<S: Write>(s: &mut S, meta: Pack) -> std::io::Result<()> {
    send(s, tag::SUCCESS, vec![meta])
}

fn failure<S: Write>(s: &mut S, code: &str, msg: &str) -> std::io::Result<()> {
    send(
        s,
        tag::FAILURE,
        vec![Pack::map([
            ("code", Pack::str(code)),
            ("message", Pack::str(msg)),
        ])],
    )
}

fn serve(tcp: TcpStream, opts: Options, log: Arc<Mutex<Vec<String>>>) -> std::io::Result<()> {
    tcp.set_nodelay(true)?;
    if let Some(cfg) = opts.tls.clone() {
        let conn = rustls::ServerConnection::new(cfg).map_err(std::io::Error::other)?;
        let mut stream = rustls::StreamOwned::new(conn, tcp);
        talk(&mut stream, &opts, &log)
    } else {
        let mut tcp = tcp;
        talk(&mut tcp, &opts, &log)
    }
}

struct Open {
    rows: VecDeque<Vec<Pack>>,
    write: bool,
    failpull: bool,
}

fn talk<S: Read + Write>(
    s: &mut S,
    opts: &Options,
    log: &Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    let note = |m: String| log.lock().unwrap().push(m);
    if opts.legacy_only {
        let mut hello = [0u8; 20];
        s.read_exact(&mut hello)?;
        if hello[8..12] == [0, 0, 1, 0xFF] || hello[4..8] == [0, 0, 1, 0xFF] {
            note("HANDSHAKE manifest refused".into());
            s.write_all(&[0, 0, 0, 0])?;
            return Ok(());
        }
        note("HANDSHAKE legacy".into());
        s.write_all(&[0, 0, 8, 5])?;
    } else {
        match server_handshake(s, 4, 8)? {
            Negotiation::Accepted { minor, .. } => note(format!("HANDSHAKE 5.{minor}")),
            Negotiation::NoCommonVersion { .. } => return Ok(()),
        }
    }
    let mut reader = MessageReader::new();
    let mut failed = false;
    let mut open: Option<Open> = None;
    let mut in_tx = false;
    loop {
        let Some(payload) = reader.read(s, 1 << 24)? else {
            return Ok(());
        };
        let req = message::parse(&payload).map_err(std::io::Error::other)?;
        let name = req.name();
        match req {
            Request::Hello(_) => {
                note("HELLO".into());
                success(
                    s,
                    Pack::map([
                        ("server", Pack::str("Mock/1")),
                        ("connection_id", Pack::str("c1")),
                    ]),
                )?;
            }
            Request::Logon(auth) => {
                let scheme = auth
                    .get("scheme")
                    .and_then(|p| p.as_str())
                    .unwrap_or("")
                    .to_string();
                note(format!("LOGON {scheme}"));
                let ok = match &opts.password {
                    None => true,
                    Some(pw) => {
                        scheme == "basic"
                            && auth.get("principal").and_then(|p| p.as_str()) == Some("admin")
                            && auth.get("credentials").and_then(|p| p.as_str()) == Some(pw.as_str())
                    }
                };
                if ok {
                    success(s, Pack::Map(vec![]))?;
                } else {
                    failure(
                        s,
                        "Neo.ClientError.Security.Unauthorized",
                        "invalid credentials",
                    )?;
                    return Ok(());
                }
            }
            Request::Run {
                query,
                params,
                extra,
            } => {
                let get = |k: &str| extra.get(k).cloned();
                let db = get("db")
                    .and_then(|p| p.as_str().map(String::from))
                    .unwrap_or_default();
                let mode = get("mode")
                    .and_then(|p| p.as_str().map(String::from))
                    .unwrap_or_default();
                let tmo = match get("tx_timeout") {
                    Some(Pack::Int(i)) => i.to_string(),
                    _ => String::new(),
                };
                note(format!("RUN {query} db={db} mode={mode} tx_timeout={tmo}"));
                if failed {
                    send(s, tag::IGNORED, vec![])?;
                    continue;
                }
                let word = query.split_whitespace().next().unwrap_or("");
                let n: usize = query
                    .split_whitespace()
                    .nth(1)
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(1);
                let mut fields = vec!["i".to_string()];
                let mut o = Open {
                    rows: VecDeque::new(),
                    write: false,
                    failpull: false,
                };
                match word {
                    "ROWS" | "SLOW" | "FAILPULL" => {
                        o.rows = (1..=n as i64).map(|i| vec![Pack::Int(i)]).collect();
                        o.failpull = word == "FAILPULL";
                        if word == "SLOW" {
                            std::thread::sleep(Duration::from_millis(300));
                        }
                    }
                    "WRITE" => o.write = true,
                    "ECHO" => {
                        fields = vec!["p".into(), "db".into(), "mode".into(), "tx_timeout".into()];
                        let p = params.get("p").cloned().unwrap_or(Pack::Null);
                        o.rows
                            .push_back(vec![p, Pack::str(db), Pack::str(mode), Pack::str(tmo)]);
                    }
                    "FAIL" => {
                        failed = true;
                        failure(
                            s,
                            "Neo.ClientError.Statement.SyntaxError",
                            "mock syntax error",
                        )?;
                        continue;
                    }
                    _ => {
                        failed = true;
                        failure(
                            s,
                            "Neo.ClientError.Statement.SyntaxError",
                            "unknown mock query",
                        )?;
                        continue;
                    }
                }
                open = Some(o);
                let run = RunSuccess {
                    fields,
                    t_first: Some(1),
                    ..Default::default()
                };
                success(s, run.to_pack())?;
            }
            Request::Pull { n, .. } => {
                note(format!("PULL {n}"));
                if failed {
                    send(s, tag::IGNORED, vec![])?;
                    continue;
                }
                let Some(o) = open.as_mut() else {
                    failed = true;
                    failure(s, "Neo.ClientError.Request.Invalid", "no open result")?;
                    continue;
                };
                if o.failpull {
                    open = None;
                    failed = true;
                    failure(
                        s,
                        "Neo.TransientError.Transaction.Terminated",
                        "snapshot expired",
                    )?;
                    continue;
                }
                let take = if n < 0 { usize::MAX } else { n as usize };
                let mut sent = 0;
                while sent < take {
                    let Some(r) = o.rows.pop_front() else { break };
                    send(s, tag::RECORD, vec![Pack::List(r)])?;
                    sent += 1;
                }
                if !o.rows.is_empty() {
                    success(s, PullSuccess::more().to_pack())?;
                } else {
                    let mut ps = PullSuccess::default();
                    if o.write {
                        ps.stats = Some(cactusdb_protocol::metadata::Stats {
                            contains_updates: true,
                            nodes_created: 1,
                            ..Default::default()
                        });
                    }
                    open = None;
                    success(s, ps.to_pack())?;
                }
            }
            Request::Discard { .. } => {
                note("DISCARD".into());
                if failed {
                    send(s, tag::IGNORED, vec![])?;
                    continue;
                }
                if open.take().is_none() {
                    failed = true;
                    failure(s, "Neo.ClientError.Request.Invalid", "no open result")?;
                    continue;
                }
                success(s, PullSuccess::default().to_pack())?;
            }
            Request::Begin(extra) => {
                let mode = extra
                    .get("mode")
                    .and_then(|p| p.as_str().map(String::from))
                    .unwrap_or_default();
                let db = extra
                    .get("db")
                    .and_then(|p| p.as_str().map(String::from))
                    .unwrap_or_default();
                note(format!("BEGIN db={db} mode={mode}"));
                in_tx = true;
                success(s, Pack::Map(vec![]))?;
            }
            Request::Commit => {
                note("COMMIT".into());
                if failed {
                    send(s, tag::IGNORED, vec![])?;
                    continue;
                }
                in_tx = false;
                success(s, Pack::map([("bookmark", Pack::str("bm-1"))]))?;
            }
            Request::Rollback => {
                note("ROLLBACK".into());
                if failed {
                    send(s, tag::IGNORED, vec![])?;
                    continue;
                }
                in_tx = false;
                success(s, Pack::Map(vec![]))?;
            }
            Request::Reset => {
                note(format!(
                    "RESET tx={in_tx} failed={failed} open={}",
                    open.is_some()
                ));
                failed = false;
                in_tx = false;
                open = None;
                success(s, Pack::Map(vec![]))?;
            }
            Request::Goodbye => {
                note("GOODBYE".into());
                return Ok(());
            }
            _ => {
                note(name.to_string());
                failure(s, "Neo.ClientError.Request.Invalid", "unsupported")?;
            }
        }
    }
}

/// A TLS server configuration with a fresh self-signed certificate for `localhost`, and the
/// certificate's DER (for fingerprints).
pub fn self_signed_tls() -> (Arc<rustls::ServerConfig>, Vec<u8>) {
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["localhost".into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
        )
        .unwrap();
    (Arc::new(cfg), cert.der().to_vec())
}
