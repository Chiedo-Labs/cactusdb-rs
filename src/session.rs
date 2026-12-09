//! The I/O-free core shared by the blocking and the async client: it builds framed requests,
//! remembers which response each one is owed, and turns server messages into [`Event`]s.
//!
//! Bolt answers requests in order, and a request may be sent before the previous answer has
//! arrived (the client pipelines `RUN` with `PULL`, and `HELLO` with `LOGON`). The session keeps a
//! queue of what is owed so that a response is always read as the thing it answers, and so that a
//! connection can tell whether it is *clean*: nothing owed, no open result, no transaction, not in
//! the failed state. Only clean connections go back to the pool without a `RESET`.

use std::collections::VecDeque;

use cactusdb_protocol::framing::frame;
use cactusdb_protocol::message::{self, Response, build, tag};
use cactusdb_protocol::metadata::{CommitSuccess, HelloSuccess, PullSuccess, RunSuccess};
use cactusdb_protocol::packstream::Pack;

use crate::error::Error;

/// What a pending response answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Expect {
    Hello,
    Logon,
    Run,
    Pull,
    Discard,
    Begin,
    Commit,
    Rollback,
    Reset,
}

/// A server message, matched to the request it answers.
#[derive(Debug)]
pub(crate) enum Event {
    Hello(#[allow(dead_code)] HelloSuccess),
    Logon,
    Run(RunSuccess),
    Record(Vec<Pack>),
    Pull(PullSuccess),
    Discard(PullSuccess),
    Begin,
    Commit(CommitSuccess),
    Rollback,
    Reset,
    /// The server skipped the request because an earlier one failed.
    Ignored(#[allow(dead_code)] Expect),
    Failure {
        expect: Expect,
        code: String,
        message: String,
    },
}

impl Event {
    pub(crate) fn into_error(self) -> Option<Error> {
        match self {
            Event::Failure {
                expect,
                code,
                message,
            } => Some(Error::from_failure(code, message, expect == Expect::Logon)),
            Event::Ignored(_) => Some(Error::Protocol(
                "the request was ignored because an earlier request on this connection failed"
                    .into(),
            )),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Session {
    pending: VecDeque<Expect>,
    in_tx: bool,
    streaming: bool,
    failed: bool,
}

impl Session {
    pub(crate) fn new() -> Self {
        Session {
            pending: VecDeque::new(),
            in_tx: false,
            streaming: false,
            failed: false,
        }
    }

    fn framed(&mut self, expect: Option<Expect>, payload: Vec<u8>) -> Vec<u8> {
        if let Some(e) = expect {
            self.pending.push_back(e);
        }
        let mut out = Vec::with_capacity(payload.len() + 4);
        frame(&payload, &mut out);
        out
    }

    pub(crate) fn hello(&mut self, user_agent: &str) -> Vec<u8> {
        self.framed(Some(Expect::Hello), build::hello(user_agent))
    }

    /// `LOGON` with the basic scheme, or the `none` scheme without credentials.
    pub(crate) fn logon(&mut self, credentials: Option<(&str, &str)>) -> Vec<u8> {
        let payload = match credentials {
            Some((user, password)) => build::logon_basic(user, password),
            None => message::encode(tag::LOGON, vec![Pack::map([("scheme", Pack::str("none"))])]),
        };
        self.framed(Some(Expect::Logon), payload)
    }

    pub(crate) fn run(&mut self, query: &str, params: Pack, extra: Pack) -> Vec<u8> {
        self.framed(Some(Expect::Run), build::run(query, params, extra))
    }

    pub(crate) fn pull(&mut self, n: i64) -> Vec<u8> {
        self.framed(Some(Expect::Pull), build::pull(n, -1))
    }

    pub(crate) fn discard(&mut self) -> Vec<u8> {
        self.framed(Some(Expect::Discard), build::discard(-1, -1))
    }

    pub(crate) fn begin(&mut self, extra: Pack) -> Vec<u8> {
        self.framed(Some(Expect::Begin), build::begin(extra))
    }

    pub(crate) fn commit(&mut self) -> Vec<u8> {
        self.framed(Some(Expect::Commit), build::commit())
    }

    pub(crate) fn rollback(&mut self) -> Vec<u8> {
        self.framed(Some(Expect::Rollback), build::rollback())
    }

    pub(crate) fn reset(&mut self) -> Vec<u8> {
        self.framed(Some(Expect::Reset), build::reset())
    }

    /// `GOODBYE` has no answer.
    pub(crate) fn goodbye(&mut self) -> Vec<u8> {
        self.framed(None, build::goodbye())
    }

    /// Responses still owed by the server.
    pub(crate) fn owed(&self) -> usize {
        self.pending.len()
    }

    pub(crate) fn in_tx(&self) -> bool {
        self.in_tx
    }

    pub(crate) fn failed(&self) -> bool {
        self.failed
    }

    /// A result is open on the server (its `RUN` succeeded and it is not finished).
    #[cfg_attr(not(feature = "tokio"), allow(dead_code))]
    pub(crate) fn streaming(&self) -> bool {
        self.streaming
    }

    /// Nothing owed, no open result, no transaction, not failed: safe to reuse as it is.
    pub(crate) fn is_clean(&self) -> bool {
        self.pending.is_empty() && !self.in_tx && !self.streaming && !self.failed
    }

    /// Reads one server message payload.
    pub(crate) fn on_message(&mut self, payload: &[u8]) -> Result<Event, Error> {
        let proto = |m: &str| Error::Protocol(m.to_string());
        let response =
            message::parse_response(payload).map_err(|e| Error::Protocol(e.to_string()))?;
        match response {
            Response::Record(values) => {
                if self.pending.front() != Some(&Expect::Pull) {
                    return Err(proto("a record arrived that no PULL asked for"));
                }
                Ok(Event::Record(values))
            }
            Response::Ignored => {
                let e = self
                    .pending
                    .pop_front()
                    .ok_or_else(|| proto("an unexpected IGNORED"))?;
                Ok(Event::Ignored(e))
            }
            Response::Failure(f) => {
                let expect = self
                    .pending
                    .pop_front()
                    .ok_or_else(|| proto("an unexpected FAILURE"))?;
                self.failed = true;
                self.streaming = false;
                Ok(Event::Failure {
                    expect,
                    code: f.code,
                    message: f.message,
                })
            }
            Response::Success(meta) => {
                let expect = self
                    .pending
                    .pop_front()
                    .ok_or_else(|| proto("an unexpected SUCCESS"))?;
                let bad = |e: cactusdb_protocol::metadata::MetadataError| Error::Protocol(e.0);
                Ok(match expect {
                    Expect::Hello => Event::Hello(HelloSuccess::from_pack(&meta).map_err(bad)?),
                    Expect::Logon => Event::Logon,
                    Expect::Run => {
                        let r = RunSuccess::from_pack(&meta).map_err(bad)?;
                        self.streaming = true;
                        Event::Run(r)
                    }
                    Expect::Pull | Expect::Discard => {
                        let p = PullSuccess::from_pack(&meta).map_err(bad)?;
                        if !p.has_more {
                            self.streaming = false;
                        }
                        if expect == Expect::Pull {
                            Event::Pull(p)
                        } else {
                            Event::Discard(p)
                        }
                    }
                    Expect::Begin => {
                        self.in_tx = true;
                        Event::Begin
                    }
                    Expect::Commit => {
                        self.in_tx = false;
                        Event::Commit(CommitSuccess::from_pack(&meta).map_err(bad)?)
                    }
                    Expect::Rollback => {
                        self.in_tx = false;
                        Event::Rollback
                    }
                    Expect::Reset => {
                        self.in_tx = false;
                        self.streaming = false;
                        self.failed = false;
                        Event::Reset
                    }
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cactusdb_protocol::metadata::{PullSuccess, RunSuccess};

    fn msg(tag: u8, meta: Pack) -> Vec<u8> {
        message::encode(tag, vec![meta])
    }

    fn run_ok(fields: &[&str]) -> Vec<u8> {
        let r = RunSuccess {
            fields: fields.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        msg(tag::SUCCESS, r.to_pack())
    }

    #[test]
    fn responses_are_matched_to_requests_in_order() {
        let mut s = Session::new();
        let _ = s.run("RETURN 1", Pack::Map(vec![]), Pack::Map(vec![]));
        let _ = s.pull(10);
        assert_eq!(s.owed(), 2);
        assert!(!s.is_clean());
        assert!(matches!(
            s.on_message(&run_ok(&["x"])).unwrap(),
            Event::Run(_)
        ));
        assert!(s.streaming());
        let rec = message::encode(tag::RECORD, vec![Pack::List(vec![Pack::Int(1)])]);
        assert!(matches!(s.on_message(&rec).unwrap(), Event::Record(v) if v == [Pack::Int(1)]));
        let more = msg(tag::SUCCESS, PullSuccess::more().to_pack());
        assert!(matches!(s.on_message(&more).unwrap(), Event::Pull(p) if p.has_more));
        assert!(s.streaming(), "has_more keeps the result open");
        let _ = s.discard();
        let done = msg(tag::SUCCESS, PullSuccess::default().to_pack());
        assert!(matches!(s.on_message(&done).unwrap(), Event::Discard(_)));
        assert!(s.is_clean());
    }

    #[test]
    fn a_failure_marks_the_session_until_reset() {
        let mut s = Session::new();
        let _ = s.run("bad", Pack::Map(vec![]), Pack::Map(vec![]));
        let _ = s.pull(10);
        let fail = message::encode(
            tag::FAILURE,
            vec![Pack::map([
                ("code", Pack::str("Neo.ClientError.Statement.SyntaxError")),
                ("message", Pack::str("no")),
            ])],
        );
        let ev = s.on_message(&fail).unwrap();
        assert!(matches!(&ev, Event::Failure { code, .. } if code.ends_with("SyntaxError")));
        assert!(matches!(ev.into_error(), Some(Error::Server { .. })));
        assert!(s.failed());
        let ignored = message::encode(tag::IGNORED, vec![]);
        assert!(matches!(
            s.on_message(&ignored).unwrap(),
            Event::Ignored(Expect::Pull)
        ));
        let _ = s.reset();
        assert!(matches!(
            s.on_message(&msg(tag::SUCCESS, Pack::Map(vec![]))).unwrap(),
            Event::Reset
        ));
        assert!(s.is_clean());
    }

    #[test]
    fn unexpected_messages_are_protocol_errors() {
        let mut s = Session::new();
        assert!(matches!(
            s.on_message(&msg(tag::SUCCESS, Pack::Map(vec![]))),
            Err(Error::Protocol(_))
        ));
        let rec = message::encode(tag::RECORD, vec![Pack::List(vec![])]);
        assert!(matches!(s.on_message(&rec), Err(Error::Protocol(_))));
        assert!(matches!(s.on_message(&[0xC0]), Err(Error::Protocol(_))));
    }

    #[test]
    fn transactions_are_tracked() {
        let mut s = Session::new();
        let _ = s.begin(Pack::Map(vec![]));
        s.on_message(&msg(tag::SUCCESS, Pack::Map(vec![]))).unwrap();
        assert!(s.in_tx() && !s.is_clean());
        let _ = s.commit();
        s.on_message(&msg(tag::SUCCESS, Pack::Map(vec![]))).unwrap();
        assert!(s.is_clean());
    }

    #[test]
    fn a_failed_logon_is_an_auth_error() {
        let mut s = Session::new();
        let _ = s.logon(Some(("a", "b")));
        let fail = message::encode(
            tag::FAILURE,
            vec![Pack::map([
                ("code", Pack::str("Neo.ClientError.Security.Unauthorized")),
                ("message", Pack::str("bad")),
            ])],
        );
        let e = s.on_message(&fail).unwrap().into_error().unwrap();
        assert!(matches!(e, Error::Auth { .. }), "{e}");
    }
}
