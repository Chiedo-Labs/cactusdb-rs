//! TLS: every trust mode against a mock server that serves TLS.
#![cfg(feature = "rustls")]

mod common;

use std::io::Write;
use std::sync::Arc;

use cactusdb::{Client, Error};
use common::{Mock, Options};
use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

struct Identity {
    /// The certificate the server presents.
    leaf_der: Vec<u8>,
    /// The CA that signed it, as PEM (what `ca_file` takes).
    ca_pem: String,
    config: Arc<rustls::ServerConfig>,
}

fn server_config(chain: Vec<CertificateDer<'static>>, key: &KeyPair) -> Arc<rustls::ServerConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let key = PrivateKeyDer::try_from(key.serialize_der()).unwrap();
    Arc::new(
        rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap(),
    )
}

/// A CA and a leaf for `localhost` and 127.0.0.1 signed by it.
fn identity() -> Identity {
    identity_for(vec!["localhost".into(), "127.0.0.1".into()])
}

fn identity_for(names: Vec<String>) -> Identity {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(vec![]).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "test ca");
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca_params, ca_key);
    let leaf_key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(names)
        .unwrap()
        .signed_by(&leaf_key, &issuer)
        .unwrap();
    Identity {
        leaf_der: leaf.der().to_vec(),
        ca_pem: ca.pem(),
        config: server_config(vec![leaf.der().clone()], &leaf_key),
    }
}

/// A self-signed leaf, as the production image generates.
fn self_signed() -> Identity {
    let key = KeyPair::generate().unwrap();
    let cert = CertificateParams::new(vec!["localhost".into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    Identity {
        leaf_der: cert.der().to_vec(),
        ca_pem: cert.pem(),
        config: server_config(vec![cert.der().clone()], &key),
    }
}

fn fingerprint(der: &[u8]) -> String {
    let d = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, der);
    cactusdb_protocol::fingerprint::to_hex(d.as_ref())
}

fn tls_mock(id: &Identity) -> Mock {
    Mock::with(Options {
        tls: Some(id.config.clone()),
        ..Options::default()
    })
}

fn query_works(client: &Client) -> bool {
    client
        .select_graph("g")
        .ro_query("ROWS 1")
        .execute()
        .and_then(|r| r.single())
        .is_ok()
}

fn port(m: &Mock) -> u16 {
    m.addr.port()
}

#[test]
fn accept_any_connects_to_a_self_signed_server() {
    let id = self_signed();
    let m = tls_mock(&id);
    let c = Client::connect(format!("cactus+ssc://localhost:{}", port(&m))).unwrap();
    assert!(query_works(&c));
}

#[test]
fn bolt_and_neo4j_schemes_work_too() {
    let id = self_signed();
    let m = tls_mock(&id);
    assert!(Client::connect(format!("bolt+ssc://localhost:{}", port(&m))).is_ok());
    assert!(Client::connect(format!("neo4j+ssc://localhost:{}", port(&m))).is_ok());
}

#[test]
fn verified_without_a_trust_source_refuses_a_self_signed_server_and_says_what_to_do() {
    let id = self_signed();
    let m = tls_mock(&id);
    let e = Client::connect(format!("cactus+s://localhost:{}", port(&m))).unwrap_err();
    let Error::Tls(msg) = &e else { panic!("{e}") };
    assert!(
        msg.contains("not trusted") && msg.contains("cactus+ssc://") && msg.contains("fingerprint"),
        "{msg}"
    );
}

#[test]
fn a_pinned_fingerprint_accepts_exactly_that_certificate() {
    let id = self_signed();
    let m = tls_mock(&id);
    let uri = format!(
        "cactus+s://localhost:{}?fingerprint={}",
        port(&m),
        fingerprint(&id.leaf_der)
    );
    assert!(query_works(&Client::connect(uri).unwrap()));
    // and the builder spelling, with the colon-less lower-case form
    let fp = fingerprint(&id.leaf_der).replace(':', "").to_lowercase();
    let c = Client::builder()
        .uri(format!("cactus+s://localhost:{}", port(&m)))
        .fingerprint(fp)
        .build()
        .unwrap();
    assert!(query_works(&c));
}

#[test]
fn a_pinned_fingerprint_refuses_every_other_certificate() {
    let served = self_signed();
    let other = self_signed();
    let m = tls_mock(&served);
    let uri = format!(
        "cactus+s://localhost:{}?fingerprint={}",
        port(&m),
        fingerprint(&other.leaf_der)
    );
    let e = Client::connect(uri).unwrap_err();
    assert!(
        matches!(&e, Error::Tls(msg) if msg.contains("pinned fingerprint")),
        "{e}"
    );
    // +ssc with a fingerprint is pinned too: a pin is never loosened
    let uri = format!(
        "cactus+ssc://localhost:{}?fingerprint={}",
        port(&m),
        fingerprint(&other.leaf_der)
    );
    assert!(matches!(Client::connect(uri), Err(Error::Tls(_))));
}

#[test]
fn a_pin_does_not_care_about_the_host_name_or_the_ca() {
    // the pin is the whole trust decision: 127.0.0.1 is not even in a self-signed cert's names
    let id = self_signed();
    let m = tls_mock(&id);
    let uri = format!(
        "cactus+s://127.0.0.1:{}?fingerprint={}",
        port(&m),
        fingerprint(&id.leaf_der)
    );
    assert!(Client::connect(uri).is_ok());
}

#[test]
fn a_ca_file_trusts_certificates_that_chain_to_it() {
    let id = identity();
    let m = tls_mock(&id);
    let mut f = tempfile_in_target("ca.pem");
    f.0.write_all(id.ca_pem.as_bytes()).unwrap();
    let c = Client::builder()
        .uri(format!("cactus+s://localhost:{}", port(&m)))
        .ca_file(&f.1)
        .build()
        .unwrap();
    assert!(query_works(&c));
}

#[test]
fn a_ca_file_still_checks_the_host_name() {
    // a certificate from the trusted CA, but for another name
    let id = identity_for(vec!["other.example".into()]);
    let m = tls_mock(&id);
    let mut f = tempfile_in_target("ca-name.pem");
    f.0.write_all(id.ca_pem.as_bytes()).unwrap();
    let e = Client::builder()
        .uri(format!("cactus+s://localhost:{}", port(&m)))
        .ca_file(&f.1)
        .build()
        .unwrap_err();
    assert!(
        matches!(&e, Error::Tls(msg) if msg.contains("not trusted")),
        "{e}"
    );
}

#[test]
fn a_ca_file_refuses_a_certificate_from_another_ca() {
    let served = identity();
    let trusted = identity();
    let m = tls_mock(&served);
    let mut f = tempfile_in_target("ca-other.pem");
    f.0.write_all(trusted.ca_pem.as_bytes()).unwrap();
    let e = Client::builder()
        .uri(format!("cactus+s://localhost:{}", port(&m)))
        .ca_file(&f.1)
        .build()
        .unwrap_err();
    assert!(matches!(e, Error::Tls(_)), "{e}");
}

#[test]
fn a_missing_or_empty_ca_file_is_a_tls_error_at_build_time() {
    let e = Client::builder()
        .uri("cactus+s://localhost:1")
        .ca_file("/definitely/not/here.pem")
        .build()
        .unwrap_err();
    assert!(matches!(&e, Error::Tls(m) if m.contains("CA file")), "{e}");
    let mut f = tempfile_in_target("empty.pem");
    f.0.write_all(b"not a certificate\n").unwrap();
    let e = Client::builder()
        .uri("cactus+s://localhost:1")
        .ca_file(&f.1)
        .build()
        .unwrap_err();
    assert!(matches!(e, Error::Tls(_)), "{e}");
}

#[test]
fn a_plain_client_against_a_tls_server_is_told_which_scheme_to_use() {
    let id = self_signed();
    let m = tls_mock(&id);
    let e = Client::connect(format!("cactus://localhost:{}", port(&m))).unwrap_err();
    let msg = e.to_string();
    assert!(matches!(e, Error::Tls(_) | Error::Handshake(_)), "{msg}");
    assert!(
        msg.contains("TLS") && (msg.contains("+ssc") || msg.contains("+s")),
        "{msg}"
    );
}

#[test]
fn a_tls_client_against_a_plain_server_is_told_to_drop_the_tls() {
    let m = Mock::start();
    let e = Client::connect(format!("cactus+ssc://localhost:{}", port(&m))).unwrap_err();
    let Error::Tls(msg) = &e else { panic!("{e}") };
    assert!(msg.contains("cactus://"), "{msg}");
}

#[test]
fn password_and_tls_work_together() {
    let id = self_signed();
    let m = Mock::with(Options {
        tls: Some(id.config.clone()),
        password: Some("pw".into()),
        ..Options::default()
    });
    let c = Client::builder()
        .uri(format!("cactus+ssc://localhost:{}", port(&m)))
        .credentials("admin", "pw")
        .build()
        .unwrap();
    assert!(query_works(&c));
    assert!(matches!(
        Client::builder()
            .uri(format!("cactus+ssc://localhost:{}", port(&m)))
            .credentials("admin", "x")
            .build(),
        Err(Error::Auth { .. })
    ));
}

#[test]
fn contradictory_options_are_refused_before_connecting() {
    let fp = "AA".repeat(32);
    assert!(matches!(
        Client::builder()
            .uri("cactus://localhost:1")
            .fingerprint(fp.clone())
            .build(),
        Err(Error::InvalidArgument(_))
    ));
    assert!(matches!(
        Client::builder()
            .uri("cactus+ssc://localhost:1")
            .ca_file("/x")
            .build(),
        Err(Error::InvalidArgument(_))
    ));
    assert!(matches!(
        Client::builder()
            .uri("cactus+s://localhost:1")
            .fingerprint(fp)
            .ca_file("/x")
            .build(),
        Err(Error::InvalidArgument(_))
    ));
}

fn tempfile_in_target(name: &str) -> (std::fs::File, std::path::PathBuf) {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let path = dir.join(format!("{}-{name}", std::process::id()));
    (std::fs::File::create(&path).unwrap(), path)
}
