# Upgrade and migration guide template

Use this template for every contract upgrade or storage-layout change.

## Motivation

Describe the problem and the issue/ADR that motivates the upgrade.

## Storage changes

List new, changed, or removed `DataKey` variants and their storage type and TTL.
State the schema version before and after (`migrate()` from/to versions).

## ABI changes

List added/changed public functions, parameters and events. State explicitly:
event topic names and error discriminants **never change**; any new error
variant is appended at the end of `SplitStreamError`.

## Migration

Document each `migrate()` step with its from/to version, the admin call sequence,
and the expected result. State whether migration is idempotent and how unknown
future versions are rejected.

## Rollback

Describe how to roll back if the upgrade fails, including the wasm hash and
storage compatibility limits.

## Verification

- [ ] Testnet dry run completed and recorded (tx hashes, contract id, wasm hash)
- [ ] Affected client repos listed: splitstream-actions, splitstream-sdk-cli
- [ ] `CHANGELOG.md` entry added
- [ ] `CONTRACT_VERSION` and the `contracts/vault/Cargo.toml` `version` bumped together
- [ ] ABI snapshot updated
- [ ] `cargo test --workspace`, `cargo clippy --all-targets -- -D warnings`, and `stellar contract build --package splitstream-vault` pass
- [ ] Docs build and address table updated
