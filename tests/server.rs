//! Integration tests against a real CactusDB server.
//!
//! They run only when `CACTUSDB_TEST_URI` is set (otherwise each test returns at once, so
//! `cargo test` passes offline). `scripts/test-integration.sh` starts the Docker images and sets the
//! variables:
//!
//! | Variable | Meaning |
//! |---|---|
//! | `CACTUSDB_TEST_URI` | connection string, for example `cactus://127.0.0.1:7687` |
//! | `CACTUSDB_TEST_USER`, `CACTUSDB_TEST_PASSWORD` | credentials, if the server needs them |

use std::time::Duration;

use cactusdb::value::{Date, LocalDateTime, Point2D};
use cactusdb::{Client, Error, QueryType, TxOptions, Value};

fn builder() -> Option<cactusdb::ClientBuilder> {
    let uri = std::env::var("CACTUSDB_TEST_URI").ok()?;
    let mut b = Client::builder().uri(uri);
    if let (Ok(u), Ok(p)) = (
        std::env::var("CACTUSDB_TEST_USER"),
        std::env::var("CACTUSDB_TEST_PASSWORD"),
    ) {
        b = b.credentials(u, p);
    }
    Some(b)
}

/// A client and a graph of its own that is empty and is dropped again when the test ends.
struct Fixture {
    client: Client,
    graph: cactusdb::Graph,
    name: String,
}

impl Fixture {
    fn new(test: &str) -> Option<Fixture> {
        let client = builder()?.build().expect("connect");
        let name = format!("it-{test}-{}", std::process::id()).replace('_', "-");
        let _ = client.delete_graph(&name);
        // The dev image creates a graph when something first writes to it, but a read of a graph
        // that does not exist yet fails there too: create it on purpose, as the production image needs.
        client.create_graph(&name).expect("create graph");
        let graph = client.select_graph(&name);
        Some(Fixture {
            client,
            graph,
            name,
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.client.delete_graph(&self.name);
    }
}

macro_rules! fixture {
    ($name:expr) => {
        match Fixture::new($name) {
            Some(f) => f,
            None => {
                eprintln!("CACTUSDB_TEST_URI is not set: skipped");
                return;
            }
        }
    };
}

#[test]
fn quickstart_flows() {
    let f = fixture!("quickstart");
    let g = &f.graph;
    let mut nodes = g
        .query("UNWIND range(1, 100) AS i CREATE (n { v:1 }) RETURN n LIMIT 10")
        .timeout(Duration::from_secs(5))
        .execute()
        .unwrap();
    let mut n = 0;
    for row in nodes.by_ref() {
        assert!(matches!(
            row.unwrap().get_at::<Value>(0).unwrap(),
            Value::Node(_)
        ));
        n += 1;
    }
    assert_eq!(n, 10);
    assert_eq!(nodes.summary().unwrap().counters.nodes_created, 100);
    assert_eq!(
        g.ro_query("MATCH (n) RETURN count(n) AS c")
            .execute()
            .unwrap()
            .single()
            .unwrap()
            .get::<i64>("c")
            .unwrap(),
        100
    );

    g.query("MATCH (n) DETACH DELETE n").run().unwrap();
    g.query(
        r#"CREATE (alice:User {id: 1, name: "Alice"}) CREATE (bob:User {id: 2, name: "Bob"})
           CREATE (post:Post {id: 101, content: "Hello World!"})
           CREATE (alice)-[:FRIENDS_WITH {since: 1640995200}]->(bob)
           CREATE (bob)-[:CREATED {time: 1701475200}]->(post)"#,
    )
    .run()
    .unwrap();
    let friends: Vec<String> = g
        .ro_query(r#"MATCH (:User {name: "Alice"})-[:FRIENDS_WITH]->(friend) RETURN friend.name AS Friend"#)
        .execute()
        .unwrap()
        .map(|r| r.unwrap().get("Friend").unwrap())
        .collect();
    assert_eq!(friends, ["Bob"]);
}

#[test]
fn parameters_round_trip_through_the_server() {
    let f = fixture!("params");
    let values = vec![
        Value::Null,
        Value::Bool(false),
        Value::Int(i64::MIN),
        Value::Int(i64::MAX),
        Value::Float(-0.5),
        Value::String("héllo ✓".into()),
        Value::String(String::new()),
        Value::List(vec![
            Value::Int(1),
            Value::Null,
            Value::List(vec![Value::String("x".into())]),
        ]),
        Value::Map(
            [
                ("a".to_string(), Value::Int(1)),
                ("b".to_string(), Value::List(vec![])),
            ]
            .into(),
        ),
        Value::Date(Date { days: 19_782 }),
        Value::LocalDateTime(LocalDateTime {
            seconds: 1_700_000_000,
            nanos: 123,
        }),
        Value::Point2D(Point2D {
            srid: 7203,
            x: 1.5,
            y: -2.5,
        }),
    ];
    for v in values {
        let got: Value = f
            .graph
            .ro_query("RETURN $p AS p")
            .param("p", v.clone())
            .execute()
            .unwrap()
            .single()
            .unwrap()
            .get("p")
            .unwrap();
        assert_eq!(got, v);
    }
}

#[test]
fn byte_arrays_are_refused_by_this_server_version() {
    let f = fixture!("bytes");
    let e = f
        .graph
        .ro_query("RETURN $p")
        .param("p", Value::Bytes(vec![1]))
        .execute()
        .unwrap_err();
    assert!(
        matches!(&e, Error::Server { code, .. } if code.ends_with("TypeError")),
        "{e}"
    );
}

#[test]
fn entities_and_paths_decode() {
    let f = fixture!("entities");
    f.graph
        .query("CREATE (:Person {name:'A', n:1})-[:KNOWS {w:2.5}]->(:Person:Admin {name:'B'})<-[:KNOWS]-(:Person {name:'C'})")
        .run()
        .unwrap();
    let row = f
        .graph
        .ro_query(
            "MATCH p = (a {name:'A'})-[r:KNOWS]->(b {name:'B'})<-[:KNOWS]-(c) RETURN a, r, b, p",
        )
        .execute()
        .unwrap()
        .single()
        .unwrap();
    let a: cactusdb::Node = row.get("a").unwrap();
    assert_eq!(a.labels, ["Person"]);
    assert_eq!(a.properties["name"], Value::String("A".into()));
    let b: cactusdb::Node = row.get("b").unwrap();
    assert!(b.labels.contains(&"Admin".to_string()));
    let r: cactusdb::Relationship = row.get("r").unwrap();
    assert_eq!(
        (r.rel_type.as_str(), r.start_id, r.end_id),
        ("KNOWS", a.id, b.id)
    );
    assert_eq!(r.properties["w"], Value::Float(2.5));
    let p: cactusdb::Path = row.get("p").unwrap();
    assert_eq!(p.nodes.len(), 3);
    assert_eq!(p.relationships.len(), 2);
    assert_eq!(p.nodes[0].id, a.id);
    assert_eq!(p.nodes[1].id, b.id);
    assert_eq!(p.relationships[0].start_id, a.id);
    // the second step walks a relationship against its direction: c -> b
    assert_eq!(p.relationships[1].end_id, b.id);
    assert_ne!(p.relationships[1].start_id, b.id);
}

#[test]
fn more_rows_than_one_batch_and_early_drop() {
    let f = fixture!("batches");
    let client = builder()
        .unwrap()
        .fetch_size(100)
        .pool_size(1)
        .build()
        .unwrap();
    let g = client.select_graph(&f.name);
    let n = g
        .ro_query("UNWIND range(1, 5000) AS i RETURN i")
        .execute()
        .unwrap()
        .collect_rows()
        .unwrap()
        .len();
    assert_eq!(n, 5000);
    let mut rs = g
        .ro_query("UNWIND range(1, 5000) AS i RETURN i")
        .execute()
        .unwrap();
    assert_eq!(rs.next().unwrap().unwrap().get_at::<i64>(0).unwrap(), 1);
    drop(rs); // DISCARD; the only pooled connection is usable again at once
    let row = g
        .ro_query("RETURN 42 AS x")
        .execute()
        .unwrap()
        .single()
        .unwrap();
    assert_eq!(row.get::<i64>("x").unwrap(), 42);
    let s = g
        .ro_query("UNWIND range(1, 5000) AS i RETURN i")
        .execute()
        .unwrap()
        .consume()
        .unwrap();
    assert_eq!(s.query_type, Some(QueryType::ReadOnly));
}

#[test]
fn errors_carry_the_server_code() {
    let f = fixture!("errors");
    let e = f
        .graph
        .ro_query("THIS IS NOT CYPHER")
        .execute()
        .unwrap_err();
    assert!(
        matches!(&e, Error::Server { code, .. } if code.starts_with("Neo.ClientError.Statement")),
        "{e}"
    );
    assert!(e.is_client_error() && !e.is_transient());
    // the connection recovers: the pool has one and it works
    assert!(
        f.graph
            .ro_query("RETURN 1")
            .execute()
            .unwrap()
            .single()
            .is_ok()
    );
    // read-only mode is enforced by the server
    let e = f.graph.ro_query("CREATE (n)").run().unwrap_err();
    assert!(
        matches!(e, Error::Server { .. }),
        "ro_query must not write: {e}"
    );
    assert_eq!(
        f.graph
            .ro_query("MATCH (n) RETURN count(n) AS c")
            .execute()
            .unwrap()
            .single()
            .unwrap()
            .get::<i64>("c")
            .unwrap(),
        0
    );
}

#[test]
fn wrong_credentials_are_an_auth_error() {
    let Some(b) = builder() else { return };
    if std::env::var("CACTUSDB_TEST_PASSWORD").is_err() {
        return; // an open server accepts anyone
    }
    let e = b
        .credentials("admin", "definitely-wrong")
        .build()
        .unwrap_err();
    assert!(matches!(e, Error::Auth { .. }), "{e}");
}

#[test]
fn transactions() {
    let f = fixture!("tx");
    let g = &f.graph;
    let count = || {
        g.ro_query("MATCH (n:T) RETURN count(n) AS c")
            .execute()
            .unwrap()
            .single()
            .unwrap()
            .get::<i64>("c")
            .unwrap()
    };
    // commit
    let mut tx = g.begin().unwrap();
    tx.query("CREATE (:T {id: $id})")
        .param("id", 1)
        .run()
        .unwrap();
    tx.query("CREATE (:T {id: $id})")
        .param("id", 2)
        .run()
        .unwrap();
    assert_eq!(
        count(),
        0,
        "uncommitted changes are invisible to other connections"
    );
    tx.commit().unwrap();
    assert_eq!(count(), 2);
    // rollback
    let mut tx = g.begin().unwrap();
    tx.query("CREATE (:T {id: 3})").run().unwrap();
    tx.rollback().unwrap();
    assert_eq!(count(), 2);
    // drop rolls back
    {
        let mut tx = g.begin().unwrap();
        tx.query("CREATE (:T {id: 4})").run().unwrap();
    }
    assert_eq!(count(), 2);
    // a read transaction reads one snapshot and refuses writes
    let mut tx = g.begin_read().unwrap();
    assert_eq!(
        tx.ro_query("MATCH (n:T) RETURN count(n) AS c")
            .execute()
            .unwrap()
            .single()
            .unwrap()
            .get::<i64>("c")
            .unwrap(),
        2
    );
    g.query("CREATE (:T {id: 5})").run().unwrap();
    assert_eq!(
        tx.ro_query("MATCH (n:T) RETURN count(n) AS c")
            .execute()
            .unwrap()
            .single()
            .unwrap()
            .get::<i64>("c")
            .unwrap(),
        2,
        "snapshot"
    );
    assert!(tx.query("CREATE (:T {id: 6})").run().is_err());
    tx.rollback().unwrap();
    assert_eq!(count(), 3);
    // a failed statement ends the transaction's usefulness; rolling back works
    let mut tx = g.begin().unwrap();
    assert!(tx.query("NOT CYPHER").run().is_err());
    assert!(tx.query("RETURN 1").run().is_err());
    tx.rollback().unwrap();
    assert!(g.ro_query("RETURN 1").run().is_ok());
    // a result dropped half-way inside a transaction
    let mut tx = g
        .begin_with(TxOptions::new().timeout(Duration::from_secs(30)))
        .unwrap();
    let mut rs = tx
        .query("UNWIND range(1, 5000) AS i RETURN i")
        .execute()
        .unwrap();
    rs.next();
    drop(rs);
    assert_eq!(
        tx.query("RETURN 7 AS x")
            .execute()
            .unwrap()
            .single()
            .unwrap()
            .get::<i64>("x")
            .unwrap(),
        7
    );
    tx.commit().unwrap();
}

#[test]
fn graph_administration() {
    let Some(client) = builder().map(|b| b.build().unwrap()) else {
        return;
    };
    let name = format!("it-admin-{}", std::process::id());
    let _ = client.delete_graph(&name);
    client.create_graph(&name).unwrap();
    let all = client.list_graphs().unwrap();
    assert!(
        all.iter().any(|g| g.name == name && !g.is_default),
        "{all:?}"
    );
    assert!(all.iter().filter(|g| g.is_default).count() == 1);
    let g = client.select_graph(&name);
    g.query("CREATE (:X)").run().unwrap();
    assert_eq!(
        client
            .list_graphs()
            .unwrap()
            .iter()
            .find(|g| g.name == name)
            .unwrap()
            .nodes,
        1
    );
    assert!(client.create_graph(&name).is_err(), "it exists");
    assert!(matches!(
        client.create_graph("bad name; DROP GRAPH x"),
        Err(Error::InvalidArgument(_))
    ));
    client.delete_graph(&name).unwrap();
    assert!(!client.list_graphs().unwrap().iter().any(|g| g.name == name));
}

#[test]
fn graphs_are_isolated() {
    let a = fixture!("iso-a");
    let b = Fixture::new("iso-b").unwrap();
    a.graph.query("CREATE (:Only {x: 1})").run().unwrap();
    let c = |f: &Fixture| {
        f.graph
            .ro_query("MATCH (n:Only) RETURN count(n) AS c")
            .execute()
            .unwrap()
            .single()
            .unwrap()
            .get::<i64>("c")
            .unwrap()
    };
    assert_eq!((c(&a), c(&b)), (1, 0));
}

#[test]
fn threads_share_one_client() {
    let f = fixture!("threads");
    let client = builder().unwrap().pool_size(4).build().unwrap();
    let handles: Vec<_> = (0..8)
        .map(|t| {
            let g = client.select_graph(&f.name);
            std::thread::spawn(move || {
                for i in 0..10 {
                    g.query("CREATE (:W {t: $t, i: $i})")
                        .param("t", t)
                        .param("i", i)
                        .run()
                        .unwrap();
                    let n = g
                        .ro_query("MATCH (n:W) RETURN count(n) AS c")
                        .execute()
                        .unwrap()
                        .single()
                        .unwrap()
                        .get::<i64>("c")
                        .unwrap();
                    assert!(n >= 1);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let n = f
        .graph
        .ro_query("MATCH (n:W) RETURN count(n) AS c")
        .execute()
        .unwrap()
        .single()
        .unwrap()
        .get::<i64>("c")
        .unwrap();
    assert_eq!(n, 80);
}

#[test]
fn the_summary_describes_the_statement() {
    let f = fixture!("summary");
    let s = f
        .graph
        .query("CREATE (a:L {x:1})-[:R]->(b:L {x:2})")
        .run()
        .unwrap();
    assert_eq!(s.counters.nodes_created, 2);
    assert_eq!(s.counters.relationships_created, 1);
    assert!(s.counters.labels_added >= 1);
    assert!(s.counters.contains_updates);
    assert_eq!(s.query_type, Some(QueryType::WriteOnly));
    assert!(
        s.bookmark.is_some(),
        "an autocommit write returns its bookmark"
    );
    let s = f
        .graph
        .ro_query("MATCH (n) RETURN n")
        .execute()
        .unwrap()
        .consume()
        .unwrap();
    assert!(!s.counters.contains_updates);
}

#[test]
fn a_time_limit_is_enforced_by_the_server() {
    let f = fixture!("timeout");
    let e = f
        .graph
        .ro_query("UNWIND range(1, 2000000000) AS i RETURN sum(i) AS s")
        .timeout(Duration::from_millis(300))
        .execute()
        .and_then(|r| r.collect_rows())
        .unwrap_err();
    assert!(matches!(e, Error::Server { .. }), "{e}");
    let after = f.graph.ro_query("RETURN 1").run();
    assert!(
        after.is_ok(),
        "and the connection is fine afterwards: {after:?}"
    );
}

#[cfg(feature = "tokio")]
mod aio {
    use super::*;
    use futures_util::StreamExt;

    async fn fixture(test: &str) -> Option<(cactusdb::aio::Client, cactusdb::aio::Graph, String)> {
        let client = builder()?.build_async().await;
        let name = format!("it-aio-{test}-{}", std::process::id());
        let _ = client.delete_graph(&name).await;
        client.create_graph(&name).await.unwrap();
        let g = client.select_graph(&name);
        Some((client, g, name))
    }

    trait BuildAsync {
        async fn build_async(self) -> cactusdb::aio::Client;
    }
    impl BuildAsync for cactusdb::ClientBuilder {
        async fn build_async(self) -> cactusdb::aio::Client {
            // the blocking builder only collects options; rebuild them for the async client
            let uri = std::env::var("CACTUSDB_TEST_URI").unwrap();
            let mut b = cactusdb::aio::Client::builder().uri(uri);
            if let (Ok(u), Ok(p)) = (
                std::env::var("CACTUSDB_TEST_USER"),
                std::env::var("CACTUSDB_TEST_PASSWORD"),
            ) {
                b = b.credentials(u, p);
            }
            let _ = self;
            b.build().await.expect("connect")
        }
    }

    #[tokio::test]
    async fn async_quickstart_and_streaming() {
        let Some((client, g, name)) = fixture("quick").await else {
            return;
        };
        let mut nodes = g
            .query("UNWIND range(1, 100) AS i CREATE (n { v:1 }) RETURN n LIMIT 10")
            .timeout(Duration::from_secs(5))
            .execute()
            .await
            .unwrap();
        let mut n = 0;
        while let Some(row) = nodes.next().await {
            assert!(matches!(
                row.unwrap().get_at::<Value>(0).unwrap(),
                Value::Node(_)
            ));
            n += 1;
        }
        assert_eq!(n, 10);
        let c = cactusdb::aio::Client::builder()
            .uri(std::env::var("CACTUSDB_TEST_URI").unwrap())
            .fetch_size(50);
        let c = match (
            std::env::var("CACTUSDB_TEST_USER"),
            std::env::var("CACTUSDB_TEST_PASSWORD"),
        ) {
            (Ok(u), Ok(p)) => c.credentials(u, p),
            _ => c,
        };
        let g2 = c.build().await.unwrap().select_graph(&name);
        let total: usize = g2
            .ro_query("UNWIND range(1, 1234) AS i RETURN i")
            .execute()
            .await
            .unwrap()
            .count()
            .await;
        assert_eq!(total, 1234);
        client.delete_graph(&name).await.unwrap();
    }

    #[tokio::test]
    async fn async_transactions_match_the_neo4rs_example() {
        let Some((client, g, name)) = fixture("tx").await else {
            return;
        };
        let id = format!("{}-{}", std::process::id(), 7);
        let mut tx = g.begin().await.unwrap();
        tx.query("CREATE (p:Person {id: $id})")
            .param("id", id.clone())
            .run()
            .await
            .unwrap();
        tx.query("CREATE (p:Person {id: $id})")
            .param("id", id.clone())
            .run()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let mut r = g
            .ro_query("MATCH (p:Person) WHERE p.id = $id RETURN p.id")
            .param("id", id)
            .execute()
            .await
            .unwrap();
        assert!(r.next().await.transpose().unwrap().is_some());
        assert!(r.next().await.transpose().unwrap().is_some());
        assert!(r.next().await.transpose().unwrap().is_none());
        client.delete_graph(&name).await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_and_dropped_work_leaves_the_pool_healthy() {
        let Some((client, g, name)) = fixture("cancel").await else {
            return;
        };
        for _ in 0..3 {
            let slow = g
                .ro_query("UNWIND range(1, 2000000000) AS i RETURN sum(i)")
                .execute();
            let _ = tokio::time::timeout(Duration::from_millis(100), slow).await;
            let mut rs = g
                .ro_query("UNWIND range(1, 5000) AS i RETURN i")
                .execute()
                .await
                .unwrap();
            rs.next().await;
            drop(rs);
            let mut tx = g.begin().await.unwrap();
            tx.query("CREATE (:Gone)").run().await.unwrap();
            drop(tx);
            let row = g
                .ro_query("MATCH (n:Gone) RETURN count(n) AS c")
                .execute()
                .await
                .unwrap()
                .single()
                .await
                .unwrap();
            assert_eq!(
                row.get::<i64>("c").unwrap(),
                0,
                "the dropped transaction was rolled back"
            );
        }
        client.delete_graph(&name).await.unwrap();
    }
}
