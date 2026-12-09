//! The blocking client against the scripted mock server (no real server needed).

mod common;

use std::time::Duration;

use cactusdb::value::{Date, Point2D};
use cactusdb::{Client, Error, QueryType, TimeoutKind, TxOptions, Value};
use common::{Mock, Options};

fn client(mock: &Mock) -> Client {
    Client::builder().uri(mock.uri()).build().unwrap()
}

#[test]
fn rows_arrive_in_batches_and_the_summary_comes_last() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .fetch_size(2)
        .build()
        .unwrap();
    let graph = client.select_graph("g");
    let mut rs = graph.ro_query("ROWS 5").execute().unwrap();
    assert_eq!(rs.columns(), ["i"]);
    assert!(rs.summary().is_none());
    let got: Vec<i64> = rs
        .by_ref()
        .map(|r| r.unwrap().get_at("0".parse().unwrap()).unwrap())
        .collect();
    assert_eq!(got, [1, 2, 3, 4, 5]);
    assert!(rs.summary().is_some());
    assert_eq!(mock.count("PULL 2"), 3, "5 rows at 2 a batch");
    assert_eq!(mock.accepted(), 1);
}

#[test]
fn run_returns_the_counters() {
    let mock = Mock::start();
    let s = client(&mock)
        .select_graph("g")
        .query("WRITE")
        .run()
        .unwrap();
    assert!(s.counters.contains_updates);
    assert_eq!(s.counters.nodes_created, 1);
    let _ = QueryType::ReadOnly;
}

#[test]
fn request_options_reach_the_server() {
    let mock = Mock::start();
    let client = client(&mock);
    let g = client.select_graph("social");
    let row = g
        .ro_query("ECHO")
        .param("p", 1)
        .timeout(Duration::from_millis(1500))
        .execute()
        .unwrap()
        .single()
        .unwrap();
    assert_eq!(row.get::<i64>("p").unwrap(), 1);
    assert_eq!(row.get::<String>("db").unwrap(), "social");
    assert_eq!(row.get::<String>("mode").unwrap(), "r");
    assert_eq!(row.get::<String>("tx_timeout").unwrap(), "1500");
    // a write on the default graph carries neither db nor mode
    let row = client
        .default_graph()
        .query("ECHO")
        .param("p", "x")
        .execute()
        .unwrap()
        .single()
        .unwrap();
    assert_eq!(row.get::<String>("db").unwrap(), "");
    assert_eq!(row.get::<String>("mode").unwrap(), "");
}

#[test]
fn the_client_query_timeout_is_the_default() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .query_timeout(Duration::from_secs(7))
        .build()
        .unwrap();
    let g = client.select_graph("g");
    let row = g.query("ECHO").execute().unwrap().single().unwrap();
    assert_eq!(row.get::<String>("tx_timeout").unwrap(), "7000");
    let row = g
        .query("ECHO")
        .timeout(Duration::from_secs(1))
        .execute()
        .unwrap()
        .single()
        .unwrap();
    assert_eq!(
        row.get::<String>("tx_timeout").unwrap(),
        "1000",
        "the query's own limit wins"
    );
}

#[test]
fn parameters_round_trip() {
    let mock = Mock::start();
    let g = client(&mock).select_graph("g");
    let values = [
        Value::Null,
        Value::Bool(true),
        Value::Int(-7),
        Value::Float(1.5),
        Value::String("héllo".into()),
        Value::Bytes(vec![0, 255]),
        Value::List(vec![Value::Int(1), Value::String("a".into())]),
        Value::Date(Date { days: 19_000 }),
        Value::Point2D(Point2D {
            srid: 7203,
            x: 1.0,
            y: 2.0,
        }),
    ];
    for v in values {
        let row = g
            .query("ECHO")
            .param("p", v.clone())
            .execute()
            .unwrap()
            .single()
            .unwrap();
        assert_eq!(row.get::<Value>("p").unwrap(), v);
    }
}

#[test]
fn a_node_cannot_be_a_parameter_and_nothing_is_sent() {
    let mock = Mock::start();
    let g = client(&mock).select_graph("g");
    let node = Value::Node(cactusdb::Node {
        id: 1,
        element_id: "1".into(),
        labels: vec![],
        properties: Default::default(),
    });
    let e = g.query("ECHO").param("p", node).execute().unwrap_err();
    assert!(
        matches!(e, Error::InvalidArgument(ref m) if m.contains("$p")),
        "{e}"
    );
    assert_eq!(mock.count("RUN"), 0);
}

#[test]
fn dropping_a_result_early_discards_the_rest_and_keeps_the_connection() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .fetch_size(3)
        .build()
        .unwrap();
    let g = client.select_graph("g");
    let mut rs = g.ro_query("ROWS 10").execute().unwrap();
    assert_eq!(rs.next().unwrap().unwrap().get_at::<i64>(0).unwrap(), 1);
    drop(rs);
    assert_eq!(mock.count("DISCARD"), 1);
    let row = g.ro_query("ROWS 1").execute().unwrap().single().unwrap();
    assert_eq!(row.get_at::<i64>(0).unwrap(), 1);
    assert_eq!(mock.accepted(), 1, "same connection");
    assert_eq!(mock.count("RESET"), 0, "a discarded result needs no reset");
}

#[test]
fn dropping_a_finished_result_sends_nothing() {
    let mock = Mock::start();
    let g = client(&mock).select_graph("g");
    let mut rs = g.ro_query("ROWS 1").execute().unwrap();
    assert!(rs.next().is_some());
    assert!(rs.next().is_none());
    drop(rs);
    assert_eq!(mock.count("DISCARD"), 0);
}

#[test]
fn a_failed_statement_is_an_error_and_the_connection_recovers() {
    let mock = Mock::start();
    let g = client(&mock).select_graph("g");
    let e = g.query("FAIL").execute().unwrap_err();
    assert!(
        matches!(&e, Error::Server { code, .. } if code.ends_with("SyntaxError")),
        "{e}"
    );
    assert!(e.is_client_error() && !e.is_transient());
    assert_eq!(e.code(), Some("Neo.ClientError.Statement.SyntaxError"));
    let row = g.ro_query("ROWS 1").execute().unwrap().single().unwrap();
    assert_eq!(row.get_at::<i64>(0).unwrap(), 1);
    assert_eq!(mock.accepted(), 1);
    assert_eq!(
        mock.count("RESET tx=false failed=true"),
        1,
        "the failed connection was reset"
    );
}

#[test]
fn a_failure_while_streaming_is_reported_once_and_is_transient() {
    let mock = Mock::start();
    let g = client(&mock).select_graph("g");
    let mut rs = g.ro_query("FAILPULL").execute().unwrap();
    let e = rs.next().unwrap().unwrap_err();
    assert!(e.is_transient(), "{e}");
    assert!(rs.next().is_none(), "the stream ends after its error");
    drop(rs);
    assert!(g.ro_query("ROWS 1").execute().unwrap().single().is_ok());
    assert_eq!(mock.accepted(), 1);
}

#[test]
fn single_wants_exactly_one_row() {
    let mock = Mock::start();
    let g = client(&mock).select_graph("g");
    assert!(g.ro_query("ROWS 1").execute().unwrap().single().is_ok());
    assert!(matches!(
        g.ro_query("ROWS 0").execute().unwrap().single(),
        Err(Error::Decode(_))
    ));
    assert!(matches!(
        g.ro_query("ROWS 2").execute().unwrap().single(),
        Err(Error::Decode(_))
    ));
    assert_eq!(
        g.ro_query("ROWS 4")
            .execute()
            .unwrap()
            .collect_rows()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(mock.accepted(), 1);
}

#[test]
fn a_transaction_commits_with_a_bookmark() {
    let mock = Mock::start();
    let g = client(&mock).select_graph("g");
    let mut tx = g.begin().unwrap();
    tx.query("WRITE").run().unwrap();
    let rows = tx
        .ro_query("ROWS 3")
        .execute()
        .unwrap()
        .collect_rows()
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(tx.commit().unwrap().as_deref(), Some("bm-1"));
    assert_eq!(mock.count("BEGIN db=g mode="), 1);
    // statements inside a transaction carry no db or mode of their own
    assert_eq!(mock.count("RUN WRITE db= mode= tx_timeout="), 1);
}

#[test]
fn read_transactions_ask_for_read_mode() {
    let mock = Mock::start();
    let g = client(&mock).select_graph("g");
    g.begin_read().unwrap().rollback().unwrap();
    assert_eq!(mock.count("BEGIN db=g mode=r"), 1);
    g.begin_with(TxOptions::new().timeout(Duration::from_secs(2)))
        .unwrap()
        .rollback()
        .unwrap();
    assert_eq!(mock.count("ROLLBACK"), 2);
}

#[test]
fn dropping_a_transaction_rolls_it_back() {
    let mock = Mock::start();
    let g = client(&mock).select_graph("g");
    {
        let mut tx = g.begin().unwrap();
        tx.query("WRITE").run().unwrap();
    }
    assert_eq!(mock.count("ROLLBACK"), 1);
    assert!(g.ro_query("ROWS 1").execute().unwrap().single().is_ok());
    assert_eq!(mock.accepted(), 1);
    assert_eq!(mock.count("RESET"), 0);
}

#[test]
fn a_result_dropped_inside_a_transaction_leaves_the_transaction_usable() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .fetch_size(2)
        .build()
        .unwrap();
    let mut tx = client.select_graph("g").begin().unwrap();
    let mut rs = tx.query("ROWS 9").execute().unwrap();
    rs.next();
    drop(rs);
    assert_eq!(
        tx.query("ROWS 1")
            .execute()
            .unwrap()
            .single()
            .unwrap()
            .get_at::<i64>(0)
            .unwrap(),
        1
    );
    tx.commit().unwrap();
}

#[test]
fn a_failed_transaction_can_only_be_rolled_back() {
    let mock = Mock::start();
    let g = client(&mock).select_graph("g");
    let mut tx = g.begin().unwrap();
    assert!(tx.query("FAIL").execute().is_err());
    let e = tx.query("ROWS 1").execute().unwrap_err();
    assert!(
        e.code().unwrap().contains("TransactionMarkedAsFailed"),
        "{e}"
    );
    tx.rollback().unwrap();
    assert_eq!(mock.count("RESET tx=true failed=true"), 1);
    assert!(g.ro_query("ROWS 1").execute().unwrap().single().is_ok());
    assert_eq!(mock.accepted(), 1);
}

#[test]
fn the_pool_is_bounded_and_waiting_times_out() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .pool_size(1)
        .acquire_timeout(Duration::from_millis(200))
        .fetch_size(1)
        .build()
        .unwrap();
    let g = client.select_graph("g");
    let busy = g.ro_query("ROWS 5").execute().unwrap(); // holds the only connection
    let started = std::time::Instant::now();
    let e = g.ro_query("ROWS 1").execute().unwrap_err();
    assert!(matches!(e, Error::Timeout(TimeoutKind::Acquire)), "{e}");
    assert!(started.elapsed() >= Duration::from_millis(190));
    drop(busy);
    assert!(g.ro_query("ROWS 1").execute().unwrap().single().is_ok());
    assert_eq!(mock.accepted(), 1);
}

#[test]
fn a_waiting_thread_gets_the_connection_when_it_is_released() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .pool_size(1)
        .fetch_size(1)
        .build()
        .unwrap();
    let g = client.select_graph("g");
    let busy = g.ro_query("ROWS 3").execute().unwrap();
    let g2 = g.clone();
    let waiter =
        std::thread::spawn(move || g2.ro_query("ROWS 1").execute().unwrap().single().is_ok());
    std::thread::sleep(Duration::from_millis(150));
    drop(busy);
    assert!(waiter.join().unwrap());
}

#[test]
fn concurrent_use_shares_the_pool() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .pool_size(3)
        .build()
        .unwrap();
    let threads: Vec<_> = (0..8)
        .map(|t| {
            let g = client.select_graph("g");
            std::thread::spawn(move || {
                for _ in 0..25 {
                    let n = g
                        .ro_query(format!("ROWS {}", t + 1))
                        .execute()
                        .unwrap()
                        .collect_rows()
                        .unwrap()
                        .len();
                    assert_eq!(n, t + 1);
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert!(
        mock.accepted() <= 3,
        "never more connections than the pool size: {}",
        mock.accepted()
    );
}

#[test]
fn an_idle_connection_the_server_closed_is_replaced() {
    let mock = Mock::start();
    let client = Client::builder()
        .uri(mock.uri())
        .idle_check(Duration::ZERO)
        .build()
        .unwrap();
    let g = client.select_graph("g");
    assert!(g.ro_query("ROWS 1").execute().unwrap().single().is_ok());
    mock.kill_connections();
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        g.ro_query("ROWS 1").execute().unwrap().single().is_ok(),
        "validated, found dead, replaced"
    );
    assert_eq!(mock.accepted(), 2);
}

#[test]
fn credentials_are_checked() {
    let mock = Mock::with(Options {
        password: Some("s3cret".into()),
        ..Options::default()
    });
    let ok = Client::builder()
        .uri(mock.uri())
        .credentials("admin", "s3cret")
        .build()
        .unwrap();
    assert!(
        ok.select_graph("g")
            .ro_query("ROWS 1")
            .execute()
            .unwrap()
            .single()
            .is_ok()
    );
    let e = Client::builder()
        .uri(mock.uri())
        .credentials("admin", "wrong")
        .build()
        .unwrap_err();
    assert!(matches!(e, Error::Auth { .. }), "{e}");
    assert!(e.is_client_error());
    let e = Client::connect(mock.uri()).unwrap_err();
    assert!(
        matches!(e, Error::Auth { .. }),
        "logon none is refused: {e}"
    );
    // credentials in the string work, and the builder's win over them
    let uri = format!("cactus://admin:s3cret@{}", mock.authority());
    assert!(Client::connect(uri.clone()).is_ok());
    let e = Client::builder()
        .uri(uri)
        .credentials("admin", "nope")
        .build()
        .unwrap_err();
    assert!(matches!(e, Error::Auth { .. }));
}

#[test]
fn no_credentials_means_logon_none() {
    let mock = Mock::start();
    let _ = client(&mock);
    assert_eq!(mock.count("LOGON none"), 1);
    assert_eq!(
        mock.count("HANDSHAKE 5.8"),
        1,
        "asks for the highest version"
    );
}

#[test]
fn a_legacy_only_server_is_reached_with_the_old_handshake() {
    let mock = Mock::with(Options {
        legacy_only: true,
        ..Options::default()
    });
    let c = client(&mock);
    assert!(
        c.select_graph("g")
            .ro_query("ROWS 1")
            .execute()
            .unwrap()
            .single()
            .is_ok()
    );
    assert_eq!(mock.count("HANDSHAKE manifest refused"), 1);
    assert_eq!(mock.count("HANDSHAKE legacy"), 1);
}

#[test]
fn closing_the_client_says_goodbye_and_refuses_further_use() {
    let mock = Mock::start();
    let c = client(&mock);
    let g = c.select_graph("g");
    assert!(g.ro_query("ROWS 1").execute().unwrap().single().is_ok());
    c.close();
    assert!(mock.wait_for("GOODBYE"));
    assert!(matches!(
        g.ro_query("ROWS 1").execute().unwrap_err(),
        Error::PoolClosed
    ));
}

#[test]
fn connecting_to_nothing_is_an_io_error_not_a_hang() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let e = Client::connect(format!("cactus://127.0.0.1:{port}")).unwrap_err();
    assert!(matches!(e, Error::Io(_)), "{e}");
}

#[test]
fn a_server_that_never_answers_times_out() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let _hold = std::thread::spawn(move || {
        let _conn = l.accept();
        std::thread::sleep(Duration::from_secs(3));
    });
    let started = std::time::Instant::now();
    let e = Client::builder()
        .uri(format!("cactus://127.0.0.1:{port}"))
        .connect_timeout(Duration::from_millis(300))
        .build()
        .unwrap_err();
    assert!(matches!(e, Error::Timeout(TimeoutKind::Connect)), "{e}");
    assert!(started.elapsed() < Duration::from_secs(2));
}
