//! The async client.

use std::sync::Arc;

use super::graph::Graph;
use super::pool::Pool;
use super::transport::Conn;
use crate::admin::{GraphInfo, graph_infos};
use crate::config::{Options, builder_setters};
use crate::error::Result;
use crate::query::check_graph_name;

/// A connection pool to a CactusDB server. Cloning is cheap and clones share the pool.
#[derive(Debug, Clone)]
pub struct Client {
    pub(crate) inner: Arc<Inner>,
}

#[derive(Debug)]
pub(crate) struct Inner {
    pub(crate) pool: Arc<Pool>,
}

impl Client {
    /// Connects with a connection string and default options (see
    /// [`crate::Client::connect`]). One connection is opened right away.
    pub async fn connect(uri: impl Into<String>) -> Result<Client> {
        Client::builder().uri(uri).build().await
    }

    /// Options for a client: credentials, pool size, timeouts, certificates.
    pub fn builder() -> ClientBuilder {
        ClientBuilder {
            opts: Options::default(),
        }
    }

    /// A handle to the graph `name` (Bolt's `db`). Nothing is sent.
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
    pub async fn list_graphs(&self) -> Result<Vec<GraphInfo>> {
        graph_infos(
            self.admin()
                .query("SHOW GRAPHS")
                .execute()
                .await?
                .collect_rows()
                .await?,
        )
    }

    /// Creates a graph (`CREATE GRAPH`; needs the administrator role).
    pub async fn create_graph(&self, name: &str) -> Result<()> {
        check_graph_name(name)?;
        self.admin()
            .query(format!("CREATE GRAPH {name}"))
            .run()
            .await
            .map(drop)
    }

    /// Deletes a graph and its data (`DROP GRAPH`; needs the administrator role).
    pub async fn delete_graph(&self, name: &str) -> Result<()> {
        check_graph_name(name)?;
        self.admin()
            .query(format!("DROP GRAPH {name}"))
            .run()
            .await
            .map(drop)
    }

    /// Closes the pool: idle connections say goodbye now, busy ones are closed when released;
    /// further use fails with [`Error::PoolClosed`](crate::Error::PoolClosed).
    pub async fn close(&self) {
        self.inner.pool.close().await;
    }
}

/// Collects the options of a [`Client`]; see [`Client::builder`].
#[derive(Debug, Clone)]
#[must_use = "call .build().await to connect"]
pub struct ClientBuilder {
    opts: Options,
}

impl ClientBuilder {
    builder_setters!();

    /// Validates the options and connects (see [`Client::connect`]).
    pub async fn build(self) -> Result<Client> {
        let cfg = self.opts.finish()?;
        let first = Conn::connect(&cfg).await?;
        let pool = Pool::new(cfg);
        pool.seed(first);
        Ok(Client {
            inner: Arc::new(Inner { pool }),
        })
    }
}
