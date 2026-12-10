//! A Rust client for [CactusDB](https://github.com/Chiedo-Labs/CactusDB), the graph database.
//!
//! The client speaks Bolt 5.4 to 5.8: a client holds a
//! connection pool, `select_graph` gives a graph handle, and a query builder runs Cypher with
//! parameters and returns typed rows.
//!
//! # Quick start
//!
//! Start the development server (plain text, no password) and connect:
//!
//! ```text
//! docker run --rm -p 7687:7687 cactuzdb/cactusdb:dev
//! ```
//!
//! ```no_run
//! use cactusdb::Client;
//!
//! let client = Client::connect("cactus://localhost:7687")?;
//! let graph = client.select_graph("social");
//!
//! graph
//!     .query("CREATE (:Person {name: $name, born: $born})")
//!     .param("name", "Ada")
//!     .param("born", 1815)
//!     .execute()?;
//!
//! for row in graph.ro_query("MATCH (p:Person) RETURN p.name AS name").execute()? {
//!     let name: String = row?.get("name")?;
//!     println!("{name}");
//! }
//! # Ok::<(), cactusdb::Error>(())
//! ```
//!
//! # The production server
//!
//! `docker run --rm -p 7687:7687 cactuzdb/cactusdb` requires TLS and a password (the server prints a
//! random `admin` password once, and the fingerprint of its self-signed certificate). A plain
//! `cactus://` string cannot connect to it:
//!
//! ```no_run
//! use cactusdb::Client;
//!
//! // Encrypted, server not authenticated (fine on localhost):
//! let client = Client::builder()
//!     .uri("cactus+ssc://localhost:7687")
//!     .credentials("admin", "<password from the server log>")
//!     .build()?;
//!
//! // Encrypted, and trusting exactly the certificate whose fingerprint the server logged:
//! let client = Client::builder()
//!     .uri("cactus+s://localhost:7687?fingerprint=AA:BB:...")
//!     .credentials("admin", "<password from the server log>")
//!     .build()?;
//! # Ok::<(), cactusdb::Error>(())
//! ```
//!
//! | Scheme | Connection |
//! |---|---|
//! | `cactus://` | plain text |
//! | `cactus+ssc://` | TLS, any certificate accepted (encrypts, does not authenticate the server) |
//! | `cactus+s://` | TLS, certificate verified: the pinned fingerprint, else the builder's CA file, else the public roots |
//!
//! `bolt` and `neo4j` are accepted in place of `cactus`. Prefer
//! [`ClientBuilder::credentials`] to a password in the string.
//!
//! # Transactions
//!
//! ```no_run
//! # let client = cactusdb::Client::connect("cactus://localhost:7687")?;
//! # let graph = client.select_graph("social");
//! let mut tx = graph.begin()?;
//! tx.query("CREATE (:Person {id: $id})").param("id", 1).execute()?.consume()?;
//! tx.query("CREATE (:Person {id: $id})").param("id", 2).execute()?.consume()?;
//! tx.commit()?; // dropping the transaction instead rolls it back
//! # Ok::<(), cactusdb::Error>(())
//! ```
//!
//! # Async
//!
//! With the `tokio` feature the same API is available in [`aio`], with `.await` on the methods
//! that do I/O. The blocking and the async client can be used in the same program.
//!
//! # Features
//!
//! | Feature | Default | Enables |
//! |---|---|---|
//! | `rustls` | yes | TLS (rustls with the AWS-LC provider, which needs a C compiler to build) |
//! | `tokio` | no | the async client in [`aio`] |
//!
//! Without `rustls`, only `cactus://` connections work; asking for TLS fails with an error that
//! names the feature.
//!
//! # Errors and retries
//!
//! Every fallible call returns [`Error`]. [`Error::is_transient`] is `true` when the server says a
//! retry may succeed (a snapshot that expired, a full write queue); this version has no retry
//! helper, so retry loops are yours. Before retrying a write, make sure it is safe to repeat.

#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

// With `tokio` but without `rustls` the dependency on tokio-rustls is pulled in and not used
// (Cargo cannot express "tokio and rustls"; see the feature table above).
#[cfg(all(feature = "tokio", not(feature = "rustls")))]
use tokio_rustls as _;

mod admin;
mod client;
mod config;
mod convert;
mod error;
mod graph;
mod pool;
mod query;
mod result;
mod row;
mod session;
mod stream;
mod summary;
mod tls;
mod transport;
mod tx;
pub mod value;

#[cfg(feature = "tokio")]
#[cfg_attr(docsrs, doc(cfg(feature = "tokio")))]
pub mod aio;

pub use admin::GraphInfo;
pub use client::{Client, ClientBuilder};
pub use convert::{FromValue, IntoValue};
pub use error::{Error, Result, TimeoutKind};
pub use graph::{Graph, Query};
pub use query::TxOptions;
pub use result::ResultSet;
pub use row::Row;
pub use summary::{Counters, QueryType, Summary};
pub use tx::{Transaction, TxQuery};
pub use value::{Map, Node, Path, Relationship, Value};
