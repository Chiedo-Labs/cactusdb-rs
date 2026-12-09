//! Without the `rustls` feature, asking for TLS is an error that names the feature.
#![cfg(not(feature = "rustls"))]

use cactusdb::{Client, Error};

#[test]
fn tls_schemes_name_the_missing_feature() {
    for uri in ["cactus+ssc://localhost:7687", "cactus+s://localhost:7687"] {
        let e = Client::connect(uri).unwrap_err();
        assert!(
            matches!(&e, Error::Tls(m) if m.contains("`rustls` feature")),
            "{e}"
        );
    }
}

#[cfg(feature = "tokio")]
#[tokio::test]
async fn the_async_client_says_the_same() {
    let e = cactusdb::aio::Client::connect("cactus+ssc://localhost:7687")
        .await
        .unwrap_err();
    assert!(
        matches!(&e, Error::Tls(m) if m.contains("`rustls` feature")),
        "{e}"
    );
}
