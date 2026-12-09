//! The async connection pool: a semaphore bounds the connections in use, a list holds idle ones.

use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::transport::Conn;
use crate::config::Config;
use crate::error::{Error, Result, TimeoutKind};

#[derive(Debug)]
pub(crate) struct Pool {
    pub(crate) cfg: Config,
    idle: Mutex<Vec<Conn>>,
    permits: Arc<Semaphore>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Pool {
    pub(crate) fn new(cfg: Config) -> Arc<Pool> {
        let permits = Arc::new(Semaphore::new(cfg.pool_size));
        Arc::new(Pool {
            cfg,
            idle: Mutex::new(Vec::new()),
            permits,
        })
    }

    pub(crate) fn seed(&self, conn: Conn) {
        lock(&self.idle).push(conn);
    }

    /// Checks a connection out: waits for a permit (bounded by the acquire timeout), then reuses an
    /// idle connection (checking it with `RESET` if it is stale or was abandoned) or opens one.
    pub(crate) async fn acquire(self: &Arc<Self>) -> Result<PooledConn> {
        let permit = match tokio::time::timeout(
            self.cfg.acquire_timeout,
            Arc::clone(&self.permits).acquire_owned(),
        )
        .await
        {
            Err(_) => return Err(Error::Timeout(TimeoutKind::Acquire)),
            Ok(Err(_)) => return Err(Error::PoolClosed),
            Ok(Ok(p)) => p,
        };
        loop {
            let candidate = lock(&self.idle).pop();
            let Some(mut conn) = candidate else {
                let conn = Conn::connect(&self.cfg).await?;
                return Ok(PooledConn {
                    conn: Some(conn),
                    pool: Arc::clone(self),
                    _permit: permit,
                });
            };
            let stale = conn.needs_reset || conn.last_used.elapsed() > self.cfg.idle_check;
            if stale && conn.validate(self.cfg.connect_timeout).await.is_err() {
                continue; // closed by the server, or stuck: try the next one
            }
            return Ok(PooledConn {
                conn: Some(conn),
                pool: Arc::clone(self),
                _permit: permit,
            });
        }
    }

    pub(crate) async fn close(&self) {
        self.permits.close();
        let idle = std::mem::take(&mut *lock(&self.idle));
        for conn in idle {
            conn.close().await;
        }
    }
}

/// A connection on loan. Dropping it (also when the future that held it is cancelled) returns it
/// to the pool, marked for `RESET` unless it is clean, or closes it if it is not trustworthy.
#[derive(Debug)]
pub(crate) struct PooledConn {
    conn: Option<Conn>,
    pool: Arc<Pool>,
    _permit: OwnedSemaphorePermit,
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
        let Some(mut conn) = self.conn.take() else {
            return;
        };
        if conn.writing || conn.broken || self.pool.permits.is_closed() {
            return; // dropping the stream closes the socket
        }
        conn.needs_reset |= !conn.session.is_clean();
        conn.last_used = Instant::now();
        lock(&self.pool.idle).push(conn);
    }
}
