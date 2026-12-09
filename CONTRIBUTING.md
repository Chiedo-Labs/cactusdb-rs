# Contributing

Thanks for helping! This repository follows the policies of the main CactusDB repository
(`CONTRIBUTING.md` there): MIT OR Apache-2.0, **DCO sign-off on every commit** (`git commit -s`),
`#![forbid(unsafe_code)]`, `cargo fmt`, `cargo clippy -- -D warnings`, `cargo deny check`.

## Working on the client

Before raising any PR, please run the following tests locally:

```bash
cargo test                                  # offline: unit tests + mock server (TLS, cancellation, pool)
cargo test --features tokio                 # adds the async client
cargo test --no-default-features            # no TLS
scripts/test-integration.sh                 # against the Docker images (needs Docker)
```
