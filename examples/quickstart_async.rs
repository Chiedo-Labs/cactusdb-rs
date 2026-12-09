//! Async quick start (needs the `tokio` feature): create 100 nodes and read a handful back.
//!
//! ```text
//! docker run --rm -p 7687:7687 cactuzdb/cactusdb:dev
//! cargo run --features tokio --example quickstart_async
//! ```

use std::time::Duration;

use cactusdb::Value;
use cactusdb::aio::Client;

#[tokio::main]
async fn main() -> Result<(), cactusdb::Error> {
    // Connect to CactusDB
    let uri = std::env::var("CACTUSDB_URI").unwrap_or_else(|_| "cactus://127.0.0.1:7687".into());
    let mut builder = Client::builder().uri(uri);
    if let (Ok(user), Ok(pass)) = (
        std::env::var("CACTUSDB_USER"),
        std::env::var("CACTUSDB_PASSWORD"),
    ) {
        builder = builder.credentials(user, pass);
    }
    let client = builder.build().await?;

    // Select the social graph
    let graph = client.select_graph("social");

    // Create 100 nodes and return a handful
    let mut nodes = graph
        .query("UNWIND range(1, 100) AS i CREATE (n { v:1 }) RETURN n LIMIT 10")
        .timeout(Duration::from_secs(5))
        .execute()
        .await?;

    // `nodes` is a `Stream<Item = Result<Row>>` too; pull rows with `.next().await`:
    while let Some(row) = nodes.next().await {
        let row = row?;
        println!("{:?}", row.get_at::<Value>(0)?);
    }
    Ok(())
}
