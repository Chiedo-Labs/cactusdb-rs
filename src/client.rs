//! The blocking client.

use std::sync::Arc;

use crate::admin::{GraphInfo, graph_infos};
use crate::config::{Options, builder_setters};
use crate::error::Result;
use crate::graph::Graph;
use crate::pool::Pool;
use crate::query::check_graph_name;
use crate::transport::blocking::Conn;

/// A connection pool to a CactusDB server. Cloning is cheap and clones share the pool; it is
/// `Send + Sync`, so one client serves a whole program.
#[derive(Debug, Clone)]
pub struct Client {
    pub(crate) inner: Arc<Inner>,
}

#[derive(Debug)]
pub(crate) struct Inner {
    pub(crate) pool: Arc<Pool>,
}

impl Client {
    /// Connects with a connection string and default options.
    ///
    /// ```no_run
    /// let client = cactusdb::Client::connect("cactus://localhost:7687")?;
    /// # Ok::<(), cactusdb::Error>(())
    /// ```
    ///
    /// # Errors
    /// An invalid string, a server that cannot be reached, a TLS or authentication failure. One
    /// connection is opened right away so that these show up here and not at the first query.
    pub fn connect(uri: impl Into<String>) -> Result<Client> {
        Client::builder().uri(uri).build()
    }

    /// Options for a client: credentials, pool size, timeouts, certificates.
    pub fn builder() -> ClientBuilder {
        ClientBuilder {
            opts: Options::default(),
        }
    }

    /// A handle to the graph `name` (Bolt's `db`). Nothing is sent; a graph that does not exist
    /// fails at its first query (the `:dev` image creates it on first use).
    pub fn select_graph(&self, name: impl AsRef<str>) -> Graph {
        Graph {
            client: self.clone(),
            name: Some(Arc::from(name.as_ref())),
        }
    }

    /// The graph named in the connection string or the builder, else the server's default graph.
    pub fn default_graph(&self) -> Graph {
        Graph {
            client: self.clone(),
            name: self.inner.pool.cfg.graph.as_deref().map(Arc::from),
        }
    }

    fn admin(&self) -> Graph {
        Graph {
            client: self.clone(),
            name: None,
        }
    }

    /// The graphs on the server (`SHOW GRAPHS`).
    pub fn list_graphs(&self) -> Result<Vec<GraphInfo>> {
        graph_infos(
            self.admin()
                .query("SHOW GRAPHS")
                .execute()?
                .collect_rows()?,
        )
    }

    /// Creates a graph (`CREATE GRAPH`; needs the administrator role).
    ///
    /// # Errors
    /// `Neo.ClientError.Database.ExistingDatabaseFound` if it exists; a name the server cannot
    /// use ([`Error::InvalidArgument`](crate::Error::InvalidArgument)).
    pub fn create_graph(&self, name: &str) -> Result<()> {
        check_graph_name(name)?;
        self.admin()
            .query(format!("CREATE GRAPH {name}"))
            .execute()?
            .consume()
            .map(drop)
    }

    /// Deletes a graph and its data (`DROP GRAPH`; needs the administrator role).
    pub fn delete_graph(&self, name: &str) -> Result<()> {
        check_graph_name(name)?;
        self.admin()
            .query(format!("DROP GRAPH {name}"))
            .execute()?
            .consume()
            .map(drop)
    }

    /// Closes the pool: idle connections are closed now and busy ones when they are released;
    /// further use fails with [`Error::PoolClosed`](crate::Error::PoolClosed).
    pub fn close(&self) {
        self.inner.pool.close();
    }
}

/// Collects the options of a [`Client`]; see [`Client::builder`].
#[derive(Debug, Clone)]
#[must_use = "call .build() to connect"]
pub struct ClientBuilder {
    opts: Options,
}

impl ClientBuilder {
    builder_setters!();

    /// Validates the options and connects (see [`Client::connect`]).
    pub fn build(self) -> Result<Client> {
        let cfg = self.opts.finish()?;
        let first = Conn::connect(&cfg)?;
        let pool = Pool::new(cfg);
        pool.seed(first);
        Ok(Client {
            inner: Arc::new(Inner { pool }),
        })
    }
}
