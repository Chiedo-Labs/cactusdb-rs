//! The state machine of one result, shared by the blocking and the async `ResultSet`.
//!
//! The front-ends loop on [`ResultCore::next_action`] and do the I/O it asks for.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::error::Error;
use crate::row::Row;
use crate::session::Event;
use crate::summary::Summary;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// A `PULL` or `DISCARD` is outstanding: read.
    Reading,
    /// The server has more records and nothing is outstanding.
    NeedPull,
    Done,
    Failed,
}

/// What the front-end must do next.
#[derive(Debug)]
pub(crate) enum Action {
    Row(Row),
    SendPull,
    SendDiscard,
    Read,
    Done,
}

#[derive(Debug)]
pub(crate) struct ResultCore {
    pub(crate) columns: Arc<[String]>,
    buffer: VecDeque<Row>,
    t_first: Option<i64>,
    summary: Option<Summary>,
    phase: Phase,
    discarding: bool,
}

impl ResultCore {
    /// A result whose `RUN` succeeded and whose first `PULL` was sent with it.
    pub(crate) fn opened(columns: Vec<String>, t_first: Option<i64>) -> Self {
        ResultCore {
            columns: columns.into(),
            buffer: VecDeque::new(),
            t_first,
            summary: None,
            phase: Phase::Reading,
            discarding: false,
        }
    }

    pub(crate) fn summary(&self) -> Option<&Summary> {
        self.summary.as_ref()
    }

    pub(crate) fn take_summary(&mut self) -> Option<Summary> {
        self.summary.take()
    }

    /// From now on drop rows and ask the server to discard what is left.
    pub(crate) fn start_discarding(&mut self) {
        self.discarding = true;
        self.buffer.clear();
    }

    pub(crate) fn is_finished(&self) -> bool {
        matches!(self.phase, Phase::Done | Phase::Failed)
    }

    #[cfg(test)]
    pub(crate) fn is_failed(&self) -> bool {
        self.phase == Phase::Failed
    }

    /// A transport error: nothing more can be read.
    pub(crate) fn fail(&mut self) {
        self.phase = Phase::Failed;
    }

    pub(crate) fn try_pop(&mut self) -> Option<Row> {
        if self.discarding {
            None
        } else {
            self.buffer.pop_front()
        }
    }

    pub(crate) fn next_action(&mut self) -> Action {
        if let Some(r) = self.try_pop() {
            return Action::Row(r);
        }
        match self.phase {
            Phase::Reading => Action::Read,
            Phase::NeedPull if self.discarding => Action::SendDiscard,
            Phase::NeedPull => Action::SendPull,
            Phase::Done | Phase::Failed => Action::Done,
        }
    }

    /// The request chosen by [`Action::SendPull`] or [`Action::SendDiscard`] was sent.
    pub(crate) fn request_sent(&mut self) {
        self.phase = Phase::Reading;
    }

    pub(crate) fn on_event(&mut self, ev: Event) -> Result<(), Error> {
        match ev {
            Event::Record(values) => {
                if !self.discarding {
                    match Row::from_record(&self.columns, values) {
                        Ok(row) => self.buffer.push_back(row),
                        Err(e) => {
                            self.phase = Phase::Failed;
                            return Err(e);
                        }
                    }
                }
                Ok(())
            }
            Event::Pull(p) | Event::Discard(p) => {
                if p.has_more {
                    self.phase = Phase::NeedPull;
                } else {
                    self.summary = Some(Summary::from_wire(self.t_first, p));
                    self.phase = Phase::Done;
                }
                Ok(())
            }
            other => {
                self.phase = Phase::Failed;
                Err(other.into_error().unwrap_or_else(|| {
                    Error::Protocol("an unexpected message arrived while reading a result".into())
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cactusdb_protocol::metadata::PullSuccess;
    use cactusdb_protocol::packstream::Pack;

    fn rec(i: i64) -> Event {
        Event::Record(vec![Pack::Int(i)])
    }

    #[test]
    fn batches_are_pulled_on_demand_and_the_summary_arrives_last() {
        let mut c = ResultCore::opened(vec!["n".into()], Some(3));
        assert!(matches!(c.next_action(), Action::Read));
        c.on_event(rec(1)).unwrap();
        c.on_event(Event::Pull(PullSuccess::more())).unwrap();
        assert!(matches!(c.next_action(), Action::Row(_)));
        assert!(
            matches!(c.next_action(), Action::SendPull),
            "buffer drained, server has more"
        );
        c.request_sent();
        c.on_event(rec(2)).unwrap();
        c.on_event(Event::Pull(PullSuccess::default())).unwrap();
        assert!(matches!(c.next_action(), Action::Row(_)));
        assert!(matches!(c.next_action(), Action::Done));
        assert_eq!(
            c.summary()
                .unwrap()
                .result_available_after
                .unwrap()
                .as_millis(),
            3
        );
    }

    #[test]
    fn discarding_drops_buffered_rows_and_sends_discard() {
        let mut c = ResultCore::opened(vec!["n".into()], None);
        c.on_event(rec(1)).unwrap();
        c.on_event(Event::Pull(PullSuccess::more())).unwrap();
        c.start_discarding();
        assert!(matches!(c.next_action(), Action::SendDiscard));
        c.request_sent();
        c.on_event(Event::Discard(PullSuccess::default())).unwrap();
        assert!(matches!(c.next_action(), Action::Done));
        assert!(c.summary().is_some());
    }

    #[test]
    fn a_failure_ends_the_result() {
        let mut c = ResultCore::opened(vec!["n".into()], None);
        let ev = Event::Failure {
            expect: crate::session::Expect::Pull,
            code: "Neo.TransientError.Transaction.Terminated".into(),
            message: "snapshot expired".into(),
        };
        let e = c.on_event(ev).unwrap_err();
        assert!(e.is_transient());
        assert!(matches!(c.next_action(), Action::Done));
        assert!(c.is_failed());
    }
}
