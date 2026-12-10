# Changelog

All notable changes are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.1] - 2026-12-10

### Changed

- Update project README.

## [0.1.0] - 2026-12-09

First release of the client library.

### Added
- Blocking client (`cactusdb::Client`) and async tokio client (`cactusdb::aio`, feature `tokio`) with the
  same shape: connection pool, graph handles, query builder, typed rows, transactions, read-only mode,
  per-query time limits, graph administration.
- Bolt 5.4 to 5.8 (manifest handshake first, legacy form as fallback), on top of `cactusdb-protocol`.
- TLS with rustls and AWS-LC (post-quantum key exchange preferred): plain, accept-any (`+ssc`), pinned
  fingerprint, CA file, public roots. Errors name the scheme to use.
- `Value` with nodes, relationships, paths, temporals and points; `IntoValue` / `FromValue`.
- Cancel safety of the async client; early drops release the server's snapshot.

---

[Unreleased]: https://github.com/Chiedo-Labs/cactusdb-rs/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/Chiedo-Labs/cactusdb-rs/releases/tag/v0.1.0...v0.1.1
