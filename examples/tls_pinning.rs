//! Connecting to the production image (TLS and a password).
//!
//! `docker run --rm -p 7687:7687 cactuzdb/cactusdb` prints a random `admin` password and the
//! SHA-256 fingerprint of its generated certificate. Then:
//!
//! ```text
//! CACTUSDB_PASSWORD='<password>' CACTUSDB_FINGERPRINT='AA:BB:...' cargo run --example tls_pinning
//! ```
//!
//! Without `CACTUSDB_FINGERPRINT` the example uses `cactus+ssc://`, which encrypts the connection
//! but does not check who answers (acceptable on localhost, not across a network).

use cactusdb::Client;

fn main() -> Result<(), cactusdb::Error> {
    let password = std::env::var("CACTUSDB_PASSWORD").expect("set CACTUSDB_PASSWORD");
    let builder = Client::builder().credentials("admin", password);
    let builder = match std::env::var("CACTUSDB_FINGERPRINT") {
        // Trust exactly this certificate (pinning).
        Ok(fp) => builder.uri("cactus+s://localhost:7687").fingerprint(fp),
        Err(_) => builder.uri("cactus+ssc://localhost:7687"),
    };
    let client = builder.build()?;

    // The production image does not create graphs on first use: create one on purpose.
    if !client.list_graphs()?.iter().any(|g| g.name == "social") {
        client.create_graph("social")?;
    }
    let row = client
        .select_graph("social")
        .ro_query("RETURN 1 + 1 AS two")
        .execute()?
        .single()?;
    println!("1 + 1 = {}", row.get::<i64>("two")?);
    for g in client.list_graphs()? {
        println!("{} (default: {}): {} nodes", g.name, g.is_default, g.nodes);
    }
    Ok(())
}
