//! A transaction with parameters (needs the `tokio` feature).
//!
//! ```text
//! docker run --rm -p 7687:7687 cactuzdb/cactusdb:dev
//! cargo run --features tokio --example transaction_async
//! ```

use cactusdb::aio::Client;

#[tokio::main]
async fn main() -> Result<(), cactusdb::Error> {
    let uri = std::env::var("CACTUSDB_URI").unwrap_or_else(|_| "127.0.0.1:7687".into());
    let uri = if uri.contains("://") {
        uri
    } else {
        format!("cactus://{uri}")
    };
    let mut builder = Client::builder().uri(uri);
    if let (Ok(user), Ok(pass)) = (
        std::env::var("CACTUSDB_USER"),
        std::env::var("CACTUSDB_PASSWORD"),
    ) {
        builder = builder.credentials(user, pass);
    }
    let graph = builder.build().await?.select_graph("social");

    {
        let mut txn = graph.begin().await?;
        // A unique id, so that the example can be run again against the same graph.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let id = format!("{}-{nanos}", std::process::id());
        txn.query("CREATE (p:Person {id: $id})")
            .param("id", id.clone())
            .run()
            .await?;
        txn.query("CREATE (p:Person {id: $id})")
            .param("id", id.clone())
            .run()
            .await?;
        txn.commit().await?;

        let mut result = graph
            .ro_query("MATCH (p:Person) WHERE p.id = $id RETURN p.id")
            .param("id", id.clone())
            .execute()
            .await?;
        assert!(result.next().await.transpose()?.is_some());
        assert!(result.next().await.transpose()?.is_some());
        assert!(result.next().await.transpose()?.is_none());
        println!("two people with id {id}, as expected");
    }
    Ok(())
}
