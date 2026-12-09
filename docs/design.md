# cactusdb-rs: the Rust client library for CactusDB

This summarises the high-level design of the client.

## Layers

| Layer | Files | Notes |
|---|---|---|
| Public API | `client.rs`, `graph.rs`, `tx.rs`, `result.rs`, `row.rs`, `value.rs`, `convert.rs`, `error.rs`, `summary.rs`, `aio/*` | blocking at the root, an identically shaped copy in `aio` |
| Pool | `pool.rs`, `aio/pool.rs` | blocking: mutex + condvar; async: mutex + tokio semaphore |
| Session core, no I/O | `session.rs`, `stream.rs`, `query.rs`, `config.rs` | written once, used by both front-ends |
| Transport, thin | `transport/blocking.rs`, `aio/transport.rs`, `tls.rs` | `std::net` + `rustls::StreamOwned`; tokio + `tokio-rustls` |

`session.rs` keeps a queue of the answers the server owes, so responses are always read as the request
they answer, and a connection knows whether it is *clean* (nothing owed, no open result, no transaction,
not failed). `stream.rs` is the state machine of one result (`Read` / `SendPull` / `SendDiscard` / `Row`
/ `Done`); each front-end only performs the I/O it asks for.

## Test layout

| File | What |
|---|---|
| unit tests in `src/` | values and calendar maths, conversions, rows, options and trust modes, the session and result state machines |
| `tests/common` | a scriptable Bolt server (state machine of the protocol, TLS, auth, legacy handshake) |
| `tests/mock_blocking.rs`, `mock_async.rs` | batches, drop semantics, transactions, pool limits and timeouts, dead idle connections, cancellation, concurrency |
| `tests/mock_tls.rs` | every trust mode: accept-any, pinned (right and wrong), CA file (right CA, wrong CA, wrong name), public roots, plain-to-TLS and TLS-to-plain |
| `tests/no_tls.rs` | the error that names the `rustls` feature |
| `tests/server.rs` | the same behaviours against a real server (`CACTUSDB_TEST_URI`), blocking and async; `scripts/test-integration.sh` runs it against the dev image, and the production image with accept-any and with a pinned fingerprint |
