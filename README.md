# cactusdb

The Rust client for [CactusDB](https://github.com/Chiedo-Labs/CactusDB), a graph database written in Rust.

* Bolt 5.4 to 5.8, against any CactusDB server
* a **blocking** client by default, and the same API on **tokio** (`cactusdb::aio`) behind a feature
* TLS with rustls (AWS-LC, post-quantum key exchange preferred), on by default
* a simple API: client, graph handle, query builder, typed rows
* a small connection pool, transactions, read-only mode, per-query time limits

> **Version 0.1.0 is a working MVP, not a polished client.**

## Quick start

Start the **development image**. It is plain text with no password, and is meant for your own
machine:

```bash
docker run --rm -p 7687:7687 cactuzdb/cactusdb:dev
```

Then install the client library:

```bash
cargo add cactusdb
```

Connect to the server from the client:

```rust
use cactusdb::Client;

fn main() -> Result<(), cactusdb::Error> {
    let client = Client::connect("cactus://127.0.0.1:7687")?;
    let graph = client.select_graph("social");

    graph
        .query("CREATE (:Person {name: $name, born: $born})")
        .param("name", "Ada")
        .param("born", 1815)
        .run()?;

    for row in graph.ro_query("MATCH (p:Person) RETURN p.name AS name").execute()? {
        let name: String = row?.get("name")?;
        println!("{name}");
    }
    Ok(())
}
```

`select_graph("social")` is Bolt's `db` field: a CactusDB server holds many independent graphs.

### The production image

`docker run --rm -p 7687:7687 cactuzdb/cactusdb` (no tag) is the secure default: TLS is required (a
generated self-signed certificate), authentication is on, and a random `admin` password is printed
**once** in the log together with the certificate's SHA-256 fingerprint. A plain `cactus://` string
cannot connect to it, and says so. Choose how much to trust:

```rust
// Encrypted, the server is not authenticated (fine on localhost, not across a network):
let client = Client::builder()
    .uri("cactus+ssc://localhost:7687")
    .credentials("admin", password)
    .build()?;

// Encrypted, and only the certificate whose fingerprint the server printed is accepted:
let client = Client::builder()
    .uri("cactus+s://localhost:7687?fingerprint=AA:BB:...")
    .credentials("admin", password)
    .build()?;
```

The production image does not create graphs on first use: create one with `client.create_graph("social")?`.

| Scheme | Connection |
|---|---|
| `cactus://` | plain text |
| `cactus+ssc://` | TLS; any certificate (encrypts, does not authenticate the server) |
| `cactus+s://` | TLS; the pinned `?fingerprint=` (or `.fingerprint(..)`), else `.ca_file(..)`, else the bundled public roots |

`bolt` and `neo4j` are accepted for `cactus`. Prefer `.credentials(..)` to a password in the string
(strings end up in logs and shell history). The graph can be part of the string:
`cactus://host:7687/social`, used by `client.default_graph()`.

## The API

|  | Blocking (`cactusdb::`) | Async (`cactusdb::aio::`, feature `tokio`) |
|---|---|---|
| connect | `Client::connect(uri)?` / `Client::builder()...build()?` | `Client::connect(uri).await?` / `...build().await?` |
| graph | `client.select_graph("g")`, `client.default_graph()` | same |
| query | `graph.query(cypher)` / `graph.ro_query(cypher)` `.param(k, v)` `.timeout(d)` `.execute()?` | `.execute().await?` |
| write-only shortcut | `.run()?` (discards rows, returns the `Summary`) | `.run().await?` |
| rows | `for row in result { row? }` | `while let Some(row) = result.next().await { row? }`, or `futures::StreamExt` |
| typed access | `row.get::<String>("name")?`, `row.get_at::<i64>(0)?` | same |
| transactions | `let mut tx = graph.begin()?; tx.query(..)..run()?; tx.commit()?` | `.await` on each |
| admin | `client.list_graphs()?`, `create_graph`, `delete_graph` | `.await` |

### Rows and values

`row.get::<T>(..)` converts to `String`, `bool`, `i8..i64`, `u8..u64`, `f32`/`f64`, `Option<T>`,
`Vec<T>`, `HashMap<String, T>`, `Node`, `Relationship`, `Path`, the temporal and point types in
`cactusdb::value`, or `Value` (anything). Conversions are strict: an integer is not silently a float,
and out-of-range integers are errors. Parameters take the same types (`IntoValue`).

```rust
let mut tx = graph.begin_read()?; // one snapshot for all its statements
let row = tx.ro_query("MATCH (n:Person) RETURN n, count(*) AS c").execute()?.single()?;
let person: cactusdb::Node = row.get("n")?;
let count: i64 = row.get("c")?;
```

### Results hold a connection

A result streams from the server in batches (1000 rows by default, `.fetch_size(n)`), on a pooled
connection that it gives back as soon as it is finished. If you stop early, **dropping the result
tells the server to discard the rest** (the async client cannot await in `Drop`; it resets the
connection when it is next checked out). An open result or transaction keeps the server's snapshot
pinned, and the server expires readers after an hour by default, so do not hold them for long.
`result.consume()` discards what is left and returns the summary.

### Errors

One `cactusdb::Error`. `error.is_transient()` is true when the server says a retry may help (a snapshot
that expired, a full write queue); `is_client_error()` when the request itself is wrong; `code()`
gives the Neo4j-style status code. There is no retry helper in 0.1: retry loops are yours, and a write
that failed with an I/O error may or may not have been applied.

### Pool, timeouts, limits

Defaults: pool of 4 connections (`.pool_size(n)`), 10 s connect timeout, 30 s acquire timeout, no query
timeout (`.query_timeout(d)` or `.timeout(d)` on a query; the server enforces it), a connection idle for
more than 30 s is checked with `RESET` when it is next used (`.idle_check(d)`). A query, a transaction
and an unfinished result each hold one connection, so a program that keeps more open than the pool
holds waits (and eventually fails with `Error::Timeout(Acquire)`).

## Examples

```bash
cargo run --example quickstart_blocking
cargo run --example social_graph
cargo run --features tokio --example quickstart_async
cargo run --features tokio --example transaction_async
CACTUSDB_PASSWORD=... CACTUSDB_FINGERPRINT=... cargo run --example tls_pinning   # production image
```

`CACTUSDB_URI`, `CACTUSDB_USER` and `CACTUSDB_PASSWORD` redirect the first four examples to another
server.

## Features

| Feature | Default | Enables |
|---|---|---|
| `rustls` | yes | TLS (rustls with AWS-LC; **building it needs a C compiler**) |
| `tokio` | no | the async client, `cactusdb::aio` |

Only talking to the `:dev` image? `cactusdb = { version = "0.1", default-features = false }` avoids
the C toolchain; TLS schemes then fail with an error that names the feature. Async only:
`default-features = false, features = ["tokio"]` (add `"rustls"` for TLS).

MSRV 1.92. `#![forbid(unsafe_code)]`. Licensed under MIT OR Apache-2.0.

## Development

See [CONTRIBUTING.md](CONTRIBUTING.md) and [docs/design.md](docs/design.md). `cargo test` runs offline (unit
tests and a scripted mock server, including TLS and cancellation); `scripts/test-integration.sh`
runs the suite against the Docker images.
