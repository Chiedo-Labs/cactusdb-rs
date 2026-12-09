//! Blocking quick start: create 100 nodes and read a handful back.
//!
//! ```text
//! docker run --rm -p 7687:7687 cactuzdb/cactusdb:dev
//! cargo run --example quickstart_blocking
//! ```
//!
//! `CACTUSDB_URI` overrides the connection string; `CACTUSDB_USER` and `CACTUSDB_PASSWORD` give
//! credentials (for the production image, with a `cactus+ssc://` string).

use std::time::Duration;

use cactusdb::{Client, Value};

fn main() -> Result<(), cactusdb::Error> {
    // Connect to CactusDB
    let uri = std::env::var("CACTUSDB_URI").unwrap_or_else(|_| "cactus://127.0.0.1:7687".into());
    let mut builder = Client::builder().uri(uri);
    if let (Ok(user), Ok(pass)) = (
        std::env::var("CACTUSDB_USER"),
        std::env::var("CACTUSDB_PASSWORD"),
    ) {
        builder = builder.credentials(user, pass);
    }
    let client = builder.build()?;

    // Select the social graph
    let graph = client.select_graph("social");

    // Create 100 nodes and return a handful
    let mut nodes = graph
        .query("UNWIND range(1, 100) AS i CREATE (n { v:1 }) RETURN n LIMIT 10")
        .timeout(Duration::from_secs(5))
        .execute()?;

    // Each item is a `Result<Row>`; read columns by index or name.
    for row in nodes.by_ref() {
        let row = row?;
        println!("{:?}", row.get_at::<Value>(0)?);
    }
    println!("{:?}", nodes.summary().map(|s| s.counters.nodes_created));
    Ok(())
}
