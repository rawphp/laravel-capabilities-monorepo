# Changelog

All notable changes to `laravel-capabilities` (Rust crate) are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html)
with **0.x pre-stable** expectations (breaking changes allowed without a major bump while major is 0).

Monorepo packaging policy (install paths, tags):  
https://github.com/rawphp/laravel-capabilities-monorepo/blob/main/docs/versioning.md

## [Unreleased]

## [0.13.1] - 2026-12-11

### Changed

- Published to crates.io.

## [0.13.0] - 2026-12-11

Tagged on the monorepo only, where the crate's `Cargo.toml` still read `0.1.0`. Install it with
`--git https://github.com/rawphp/laravel-capabilities-monorepo --tag v0.13.0`. Tags on
`rawphp/laravel-capabilities-rust` start with the release after it.

### Added

- **Registry and `CapabilityBus`.** Capabilities are defined once with typed input and output,
  `authorize` and `run`, and registered on `CapabilitiesServiceProvider`. Every entry point
  invokes them through one pipeline: surfaces, JSON Schema validation, `authorize`,
  idempotency, `run`, output validation and an audit log line.
- **v1 HTTP capability API**, held to the monorepo's wire contract
  [`contract/wire/v1`](https://github.com/rawphp/laravel-capabilities-monorepo/tree/main/contract/wire/v1),
  which the Go `capabilities` CLI speaks. The caller comes from the token row, never from a
  client header.
- **Token and idempotency stores**, in memory and in SQL through `Db`, on MySQL 8 / MariaDB
  (`mysql`), PostgreSQL (`postgres`) and SQLite (`sqlite`). `LaravelDb` runs them on the app's
  connection.
- **Migrations** for the `capability_tokens` and `capability_idempotency` tables.
- **Commands:** `capabilities:token` (issue or revoke a token), `capabilities:list`,
  `capabilities:run` (invoke with caller `artisan`) and `capabilities:prune` (delete expired
  completed idempotency rows, scheduled daily).
- **Agent skill** at `skills/laravel-capabilities/SKILL.md`, for apps to copy into their own
  agent skills.
