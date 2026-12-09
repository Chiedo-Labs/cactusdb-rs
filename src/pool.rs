//! The blocking connection pool: lazy, bounded, with a checkout timeout.

use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

use crate::config::Config;
use crate::error::{Error, Result, TimeoutKind};
use crate::transport::blocking::Conn;

#[derive(Debug, Default)]
struct State {
    idle: Vec<Conn>,
    /// Connections that exist: idle, checked out, or being opened.
    total: usize,
    closed: bool,
}

#[derive(Debug)]
pub(crate) struct Pool {
    pub(crate) cfg: Config,
    state: Mutex<State>,
    freed: Condvar,
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Pool {
    pub(crate) fn new(cfg: Config) -> Arc<Pool> {
        Arc::new(Pool {
            cfg,
            state: Mutex::new(State::default()),
            freed: Condvar::new(),
        })
    }

    /// Adds an already-open connection (the one `Client::connect` opens to fail fast).
    pub(crate) fn seed(&self, conn: Conn) {
        let mut st = lock(&self.state);
        st.total += 1;
        st.idle.push(conn);
    }

    fn give_up_slot(&self) {
        lock(&self.state).total -= 1;
        self.freed.notify_one();
    }

    /// Checks a connection out, opening one if the pool has room, else waiting.
    pub(crate) fn acquire(self: &Arc<Self>) -> Result<PooledConn> {
        let deadline = Instant::now() + self.cfg.acquire_timeout;
        let mut st = lock(&self.state);
        loop {
            if st.closed {
                return Err(Error::PoolClosed);
            }
            if let Some(mut conn) = st.idle.pop() {
                drop(st);
                let stale = conn.needs_reset || conn.last_used.elapsed() > self.cfg.idle_check;
                if stale && conn.validate(self.cfg.connect_timeout).is_err() {
                    drop(conn); // the server closed it, or it is stuck: use another
                    self.give_up_slot();
                    st = lock(&self.state);
                    continue;
                }
                return Ok(PooledConn {
                    conn: Some(conn),
                    pool: Arc::clone(self),
                });
            }
            if st.total < self.cfg.pool_size {
                st.total += 1;
                drop(st);
                return match Conn::connect(&self.cfg) {
                    Ok(conn) => Ok(PooledConn {
                        conn: Some(conn),
                        pool: Arc::clone(self),
                    }),
                    Err(e) => {
                        self.give_up_slot();
                        Err(e)
                    }
                };
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::Timeout(TimeoutKind::Acquire));
            }
            st = self
                .freed
                .wait_timeout(st, deadline - now)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    fn release(&self, mut conn: Conn) {
        let mut st = lock(&self.state);
        if conn.broken || st.closed {
            st.total -= 1;
            drop(st);
            self.freed.notify_one();
            drop(conn); // sends GOODBYE outside the lock
            return;
        }
        conn.needs_reset |= !conn.session.is_clean();
        conn.last_used = Instant::now();
        st.idle.push(conn);
        drop(st);
        self.freed.notify_one();
    }

    /// Closes the pool: idle connections are dropped now, busy ones when they come back, and
    /// everything waiting for a connection fails with [`Error::PoolClosed`].
    pub(crate) fn close(&self) {
        let idle = {
            let mut st = lock(&self.state);
            st.closed = true;
            st.total -= st.idle.len();
            std::mem::take(&mut st.idle)
        };
        self.freed.notify_all();
        drop(idle);
    }
}

/// A connection on loan; it goes back to the pool when dropped.
#[derive(Debug)]
pub(crate) struct PooledConn {
    conn: Option<Conn>,
    pool: Arc<Pool>,
}

impl Deref for PooledConn {
    type Target = Conn;
    fn deref(&self) -> &Conn {
        self.conn.as_ref().expect("connection present until drop")
    }
}

impl DerefMut for PooledConn {
    fn deref_mut(&mut self) -> &mut Conn {
        self.conn.as_mut().expect("connection present until drop")
    }
}

impl Drop for PooledConn {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.pool.release(conn);
        }
    }
}
