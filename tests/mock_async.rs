//! The async client against the scripted mock server, including cancellation.
#![cfg(feature = "tokio")]

mod common;

use std::time::Duration;

use cactusdb::aio::Client;
use cactusdb::{Error, TimeoutKind, Value};
use common::{Mock, Options};
use futures_util::StreamExt;

async fn client(mock: &Mock) -> Client {
    Client::builder().uri(mock.uri()).build().await.unwrap()
}

#[tokio::test]
async fn rows_stream_in_batches_with_next_and_as_a_stream() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .fetch_size(2)
        .build()
        .await
        .unwrap();
    let g = client.select_graph("g");
    let mut rs = g.ro_query("ROWS 5").execute().await.unwrap();
    assert_eq!(rs.columns(), ["i"]);
    let mut got = vec![];
    while let Some(row) = rs.next().await {
        got.push(row.unwrap().get_at::<i64>(0).unwrap());
    }
    assert_eq!(got, [1, 2, 3, 4, 5]);
    assert!(rs.summary().is_some());
    assert_eq!(mock.count("PULL 2"), 3);

    let rs = g.ro_query("ROWS 5").execute().await.unwrap();
    let all: Vec<i64> = rs
        .map(|r| r.unwrap().get_at::<i64>(0).unwrap())
        .collect()
        .await;
    assert_eq!(
        all,
        [1, 2, 3, 4, 5],
        "futures::StreamExt works on the result"
    );
    assert_eq!(mock.accepted(), 1);
}

#[tokio::test]
async fn options_parameters_and_results() {
    let mock = Mock::start();
    let g = client(&mock).await.select_graph("social");
    let row = g
        .ro_query("ECHO")
        .param("p", vec![1, 2])
        .timeout(Duration::from_millis(900))
        .execute()
        .await
        .unwrap()
        .single()
        .await
        .unwrap();
    assert_eq!(row.get::<Vec<i64>>("p").unwrap(), [1, 2]);
    assert_eq!(row.get::<String>("db").unwrap(), "social");
    assert_eq!(row.get::<String>("mode").unwrap(), "r");
    assert_eq!(row.get::<String>("tx_timeout").unwrap(), "900");
    assert_eq!(
        g.query("WRITE").run().await.unwrap().counters.nodes_created,
        1
    );
    assert_eq!(
        g.ro_query("ROWS 4")
            .execute()
            .await
            .unwrap()
            .collect_rows()
            .await
            .unwrap()
            .len(),
        4
    );
    assert!(matches!(
        g.ro_query("ROWS 2").execute().await.unwrap().single().await,
        Err(Error::Decode(_))
    ));
    let e = g.query("FAIL").execute().await.unwrap_err();
    assert_eq!(e.code(), Some("Neo.ClientError.Statement.SyntaxError"));
    assert!(
        g.ro_query("ROWS 1")
            .execute()
            .await
            .unwrap()
            .single()
            .await
            .is_ok()
    );
    assert_eq!(mock.accepted(), 1);
    assert_eq!(mock.count("RESET tx=false failed=true"), 1);
}

#[tokio::test]
async fn a_result_dropped_early_is_cleaned_up_by_a_reset_at_the_next_checkout() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .fetch_size(2)
        .build()
        .await
        .unwrap();
    let g = client.select_graph("g");
    let mut rs = g.ro_query("ROWS 10").execute().await.unwrap();
    assert!(rs.next().await.is_some());
    drop(rs);
    let row = g
        .ro_query("ROWS 1")
        .execute()
        .await
        .unwrap()
        .single()
        .await
        .unwrap();
    assert_eq!(
        row.get_at::<i64>(0).unwrap(),
        1,
        "no leftovers of the dropped result"
    );
    assert_eq!(mock.accepted(), 1);
    assert_eq!(mock.count("RESET tx=false failed=false open=true"), 1);
}

#[tokio::test]
async fn consuming_leaves_the_connection_clean() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .fetch_size(2)
        .build()
        .await
        .unwrap();
    let g = client.select_graph("g");
    let mut rs = g.ro_query("ROWS 10").execute().await.unwrap();
    rs.next().await;
    rs.consume().await.unwrap();
    assert_eq!(mock.count("DISCARD"), 1);
    assert!(
        g.ro_query("ROWS 1")
            .execute()
            .await
            .unwrap()
            .single()
            .await
            .is_ok()
    );
    assert_eq!(mock.count("RESET"), 0);
}

#[tokio::test]
async fn a_cancelled_request_never_leaves_a_connection_that_looks_clean() {
    let mock = Mock::start();
    let g = client(&mock).await.select_graph("g");
    // the future is dropped while the server is still working on RUN
    let r = tokio::time::timeout(Duration::from_millis(60), g.ro_query("SLOW").execute()).await;
    assert!(r.is_err(), "timed out");
    // the stale answers of the cancelled request must not be mistaken for the next one's
    let rows = g
        .ro_query("ROWS 3")
        .execute()
        .await
        .unwrap()
        .collect_rows()
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r.get_at::<i64>(0).unwrap())
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(mock.accepted(), 1, "the connection was reset and reused");
    assert!(mock.count("RESET") >= 1);
}

#[tokio::test]
async fn cancelling_many_requests_keeps_the_pool_consistent() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .pool_size(2)
        .build()
        .await
        .unwrap();
    let g = client.select_graph("g");
    for i in 0..5u64 {
        let _ =
            tokio::time::timeout(Duration::from_millis(20 + i), g.ro_query("SLOW").execute()).await;
        let n = g
            .ro_query("ROWS 2")
            .execute()
            .await
            .unwrap()
            .collect_rows()
            .await
            .unwrap()
            .len();
        assert_eq!(n, 2);
    }
    assert!(mock.accepted() <= 3);
}

#[tokio::test]
async fn transactions_commit_and_roll_back() {
    let mock = Mock::start();
    let g = client(&mock).await.select_graph("g");
    let mut tx = g.begin().await.unwrap();
    tx.query("WRITE").run().await.unwrap();
    assert_eq!(
        tx.ro_query("ROWS 3")
            .execute()
            .await
            .unwrap()
            .collect_rows()
            .await
            .unwrap()
            .len(),
        3
    );
    assert_eq!(tx.commit().await.unwrap().as_deref(), Some("bm-1"));
    let tx = g.begin_read().await.unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(mock.count("BEGIN db=g mode=r"), 1);
    assert_eq!(mock.count("ROLLBACK"), 1);
}

#[tokio::test]
async fn a_dropped_transaction_is_rolled_back_by_the_next_checkout() {
    let mock = Mock::start();
    let g = client(&mock).await.select_graph("g");
    {
        let mut tx = g.begin().await.unwrap();
        tx.query("WRITE").run().await.unwrap();
    }
    assert!(
        g.ro_query("ROWS 1")
            .execute()
            .await
            .unwrap()
            .single()
            .await
            .is_ok()
    );
    assert_eq!(mock.accepted(), 1);
    assert_eq!(mock.count("RESET tx=true"), 1);
}

#[tokio::test]
async fn a_result_dropped_inside_a_transaction_does_not_poison_it() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .fetch_size(2)
        .build()
        .await
        .unwrap();
    let mut tx = client.select_graph("g").begin().await.unwrap();
    let mut rs = tx.query("ROWS 9").execute().await.unwrap();
    rs.next().await;
    drop(rs);
    let row = tx
        .query("ROWS 1")
        .execute()
        .await
        .unwrap()
        .single()
        .await
        .unwrap();
    assert_eq!(row.get_at::<i64>(0).unwrap(), 1);
    // and once more, dropping with a batch still in flight
    let mut rs = tx.query("ROWS 9").execute().await.unwrap();
    assert!(rs.next().await.is_some());
    drop(rs);
    tx.commit().await.unwrap();
    assert_eq!(mock.count("RESET"), 0);
}

#[tokio::test]
async fn a_failed_transaction_can_only_be_rolled_back() {
    let mock = Mock::start();
    let g = client(&mock).await.select_graph("g");
    let mut tx = g.begin().await.unwrap();
    assert!(tx.query("FAIL").execute().await.is_err());
    let e = tx.query("ROWS 1").execute().await.unwrap_err();
    assert!(
        e.code().unwrap().contains("TransactionMarkedAsFailed"),
        "{e}"
    );
    tx.rollback().await.unwrap();
    assert!(
        g.ro_query("ROWS 1")
            .execute()
            .await
            .unwrap()
            .single()
            .await
            .is_ok()
    );
    assert_eq!(mock.accepted(), 1);
}

#[tokio::test]
async fn the_pool_is_bounded_and_waiting_times_out_or_succeeds() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .pool_size(1)
        .acquire_timeout(Duration::from_millis(200))
        .fetch_size(1)
        .build()
        .await
        .unwrap();
    let g = client.select_graph("g");
    let busy = g.ro_query("ROWS 5").execute().await.unwrap();
    let e = g.ro_query("ROWS 1").execute().await.unwrap_err();
    assert!(matches!(e, Error::Timeout(TimeoutKind::Acquire)), "{e}");
    drop(busy);
    assert!(
        g.ro_query("ROWS 1")
            .execute()
            .await
            .unwrap()
            .single()
            .await
            .is_ok()
    );
    assert_eq!(mock.accepted(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_tasks_share_a_small_pool() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .pool_size(3)
        .build()
        .await
        .unwrap();
    let tasks: Vec<_> = (0..16usize)
        .map(|t| {
            let g = client.select_graph("g");
            tokio::spawn(async move {
                for _ in 0..20 {
                    let n = g
                        .ro_query(format!("ROWS {}", t + 1))
                        .execute()
                        .await
                        .unwrap()
                        .collect_rows()
                        .await
                        .unwrap()
                        .len();
                    assert_eq!(n, t + 1);
                }
            })
        })
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    assert!(mock.accepted() <= 3, "{}", mock.accepted());
}

#[tokio::test]
async fn an_idle_connection_the_server_closed_is_replaced() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .idle_check(Duration::ZERO)
        .build()
        .await
        .unwrap();
    let g = client.select_graph("g");
    assert!(
        g.ro_query("ROWS 1")
            .execute()
            .await
            .unwrap()
            .single()
            .await
            .is_ok()
    );
    mock.kill_connections();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        g.ro_query("ROWS 1")
            .execute()
            .await
            .unwrap()
            .single()
            .await
            .is_ok()
    );
    assert_eq!(mock.accepted(), 2);
}

#[tokio::test]
async fn credentials_and_legacy_servers() {
    let mock = Mock::with(Options {
        password: Some("pw".into()),
        ..Options::default()
    });
    assert!(
        Client::builder()
            .uri(mock.uri())
            .credentials("admin", "pw")
            .build()
            .await
            .is_ok()
    );
    let e = Client::builder()
        .uri(mock.uri())
        .credentials("admin", "bad")
        .build()
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Auth { .. }), "{e}");
    let legacy = Mock::with(Options {
        legacy_only: true,
        ..Options::default()
    });
    assert!(
        client(&legacy)
            .await
            .select_graph("g")
            .ro_query("ROWS 1")
            .execute()
            .await
            .unwrap()
            .single()
            .await
            .is_ok()
    );
    assert_eq!(legacy.count("HANDSHAKE legacy"), 1);
}

#[tokio::test]
async fn closing_the_client_says_goodbye_and_refuses_further_use() {
    let mock = Mock::start();
    let c = client(&mock).await;
    let g = c.select_graph("g");
    assert!(
        g.ro_query("ROWS 1")
            .execute()
            .await
            .unwrap()
            .single()
            .await
            .is_ok()
    );
    c.close().await;
    assert!(mock.wait_for("GOODBYE"));
    assert!(matches!(
        g.ro_query("ROWS 1").execute().await.unwrap_err(),
        Error::PoolClosed
    ));
}

#[tokio::test]
async fn values_round_trip() {
    let mock = Mock::start();
    let g = client(&mock).await.select_graph("g");
    for v in [
        Value::Null,
        Value::Int(5),
        Value::String("é".into()),
        Value::Bytes(vec![1, 2]),
    ] {
        let row = g
            .query("ECHO")
            .param("p", v.clone())
            .execute()
            .await
            .unwrap()
            .single()
            .await
            .unwrap();
        assert_eq!(row.get::<Value>("p").unwrap(), v);
    }
}

#[cfg(feature = "rustls")]
mod tls {
    use super::*;

    fn fp(der: &[u8]) -> String {
        let d = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, der);
        cactusdb_protocol::fingerprint::to_hex(d.as_ref())
    }

    #[tokio::test]
    async fn the_trust_modes_work_in_the_async_client() {
        let (cfg, der) = common::self_signed_tls();
        let m = Mock::with(Options {
            tls: Some(cfg),
            ..Options::default()
        });
        let port = m.addr.port();
        let ok = Client::connect(format!("cactus+ssc://localhost:{port}"))
            .await
            .unwrap();
        assert!(
            ok.select_graph("g")
                .ro_query("ROWS 1")
                .execute()
                .await
                .unwrap()
                .single()
                .await
                .is_ok()
        );
        let pinned = format!("cactus+s://localhost:{port}?fingerprint={}", fp(&der));
        assert!(Client::connect(pinned).await.is_ok());
        let wrong = format!(
            "cactus+s://localhost:{port}?fingerprint={}",
            "AA".repeat(32)
        );
        assert!(matches!(Client::connect(wrong).await, Err(Error::Tls(m)) if m.contains("pinned")));
        let e = Client::connect(format!("cactus+s://localhost:{port}"))
            .await
            .unwrap_err();
        assert!(
            matches!(&e, Error::Tls(m) if m.contains("not trusted")),
            "{e}"
        );
        let e = Client::connect(format!("cactus://localhost:{port}"))
            .await
            .unwrap_err();
        assert!(e.to_string().contains("TLS"), "{e}");
    }

    #[tokio::test]
    async fn tls_against_a_plain_server_names_the_fix() {
        let m = Mock::start();
        let e = Client::connect(format!("cactus+ssc://localhost:{}", m.addr.port()))
            .await
            .unwrap_err();
        assert!(
            matches!(&e, Error::Tls(msg) if msg.contains("cactus://")),
            "{e}"
        );
    }
}
