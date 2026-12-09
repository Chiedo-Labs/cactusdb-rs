//! The async client, on the tokio runtime (`tokio` feature).
//!
//! It has the same names and shape as the blocking client at the crate root, with `.await` on the
//! methods that do I/O: [`Client`], [`Graph`], [`Query`], [`Transaction`], [`ResultSet`]. Values,
//! rows, errors and summaries are shared with the blocking client.
//!
//! ```no_run
//! use cactusdb::aio::Client;
//!
//! # async fn demo() -> Result<(), cactusdb::Error> {
//! let client = Client::connect("cactus://localhost:7687").await?;
//! let graph = client.select_graph("social");
//! let mut rows = graph.ro_query("UNWIND range(1, 3) AS i RETURN i").execute().await?;
//! while let Some(row) = rows.next().await {
//!     println!("{}", row?.get::<i64>("i")?);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Cancellation
//!
//! Dropping a future (a timeout, `select!`) never leaves a connection that looks clean: a request
//! interrupted while it was being written closes the connection, and one interrupted while its
//! answer was being read marks the connection for a `RESET` when it is next checked out. Dropping a
//! [`ResultSet`] early, or a [`Transaction`] without committing, cannot `await` in `Drop`, so the
//! same `RESET` (one extra round trip, on the next use) cleans up the server side.
//!
//! [`ResultSet`] implements [`futures_core::Stream`] as well as having an inherent `next`.

mod client;
mod graph;
mod pool;
mod result;
mod transport;
mod tx;

pub use client::{Client, ClientBuilder};
pub use graph::{Graph, Query};
pub use result::ResultSet;
pub use tx::{Transaction, TxQuery};

pub use crate::{GraphInfo, TxOptions};
