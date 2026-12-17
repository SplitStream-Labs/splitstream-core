# Developer guide

## Local setup

- **Rust 1.91+** — `rust-version = "1.91"` in the workspace manifest, required
  for the `wasm32v1-none` Soroban target and the MSRV declared by
  `soroban-sdk` 28.0.0.
- **Soroban target** — `rustup target add wasm32v1-none`.
- **`soroban-sdk` is pinned to `28.0.0`** in `contracts/vault/Cargo.toml`. Do
  not use release candidates. The test dependency uses the same version with the
  `testutils` feature.
- **`stellar-cli` 28.x** — pinned to the SDK major so the wasm path used
  locally matches the one used for the Testnet deployment. CI pins `28.1.0`.
  SDK 28 refuses to emit a contract artifact from a CLI older than 25.2.0, so
  a matching CLI is required, not optional.
  Install it from the release binary
  (`stellar-cli-<version>-x86_64-unknown-linux-gnu.tar.gz`) rather than
  building it.

```bash
rustup target add wasm32v1-none
cargo check --all-targets
```

## Build and test

```bash
# Tests — soroban-sdk testutils, no network needed
cargo test --workspace

# Lint
cargo clippy --all-targets -- -D warnings

# Deployable wasm
stellar contract build --package splitstream-vault
# artifact: target/wasm32v1-none/release/splitstream_vault.wasm (~20 KB)
```

CI (`.github/workflows/ci.yml`) runs `cargo check --all-targets`,
`cargo test --all-targets`, `cargo clippy --all-targets -- -D warnings` and
`stellar contract build` on every push and PR to `main`. Keep all four green.

### Do not `cargo build` for the artifact

**`cargo build` does not produce a valid Soroban wasm.** Building the crate
with plain cargo produces a host-target binary that will not deploy; the
`wasm32v1-none` path is a different build entirely, which is why CI exercises
`stellar contract build` as a separate step from `cargo test`. Always produce
the deployable artifact with `stellar contract build --package
splitstream-vault`.

The release profile in the workspace manifest (`opt-level = "z"`,
`overflow-checks = true`, `lto = true`, `codegen-units = 1`, `panic = "abort"`,
`strip = "symbols"`) is tuned for wasm size and is the profile that produces the
~20 KB artifact.

Tests use the SDK's testutils: `Env::default()`, `env.register(...)`, and
`env.mock_all_auths()` for the happy paths, with per-address `MockAuth` for the
authorization suites. The `register`/`mock_auths` APIs have changed across SDK
majors — check them against the pinned version. Tests are one module per feature
in `contracts/vault/src/test.rs`.

## Deployment

Three steps: build, deploy, initialize.

```bash
# 1. Build the artifact
stellar contract build --package splitstream-vault

# 2. Deploy it to Testnet
stellar contract deploy \
  --wasm target/wasm32v1-none/release/splitstream_vault.wasm \
  --source-account <identity> \
  --network testnet

# 3. Initialize with the admin, the oracle key, and the settlement token
stellar contract invoke \
  --id <VAULT_CONTRACT_ID> \
  --source-account <admin identity> \
  --network testnet \
  -- initialize \
    --admin <ADMIN_ADDRESS> \
    --oracle <ORACLE_ADDRESS> \
    --token CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC
```

Flag names in `stellar contract deploy`/`invoke` have moved between CLI majors —
verify them with `--help` against your pinned `stellar-cli`.

`initialize` requires the admin's authorization, so the source account must be
the admin identity. Two separate addresses are expected: `--admin` (maintainer
key, gates disputes, splits, vesting and sweeps) and `--oracle` (the CI relay
key, gates root posting and automated distributions). Neither can be changed
afterward, so get both right the first time. `initialize` is one-shot:
a second call fails with `AlreadyInitialized`.

Each deployment holds one SEP-41 token, chosen at `initialize`; a second vault
can point at a different token.

### Worked example: the current Testnet deployment

This is the record of that sequence for the live Testnet vault:

| Step | Value |
|---|---|
| Built artifact | `target/wasm32v1-none/release/splitstream_vault.wasm` (22,606 bytes) |
| Built with | `stellar-cli` 28.1.0, `soroban-sdk` 28.0.0 |
| Deployed vault | `CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT` |
| Admin passed to `initialize` | `GDTEFWNE6KIWYKU4GIVINPIIQ26E2ZMNCHCQOHFUIEFV3E4UJWVROB54` |
| Oracle passed to `initialize` | `GAW3G4BHBS37J2V3TBX4FGTIY3JXUF6YG44AAQDRV7QE2KHBEMROMJVX` |
| Token passed to `initialize` | `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC` (native XLM SAC) |
| Network | `testnet` — Test SDF Network ; September 2015 |
| Deploy tx | https://stellar.expert/explorer/testnet/tx/05486762036ebad10fb488e657fe4efaa625a5a1438b397e86ee09727a937592 |
| `initialize` tx | https://stellar.expert/explorer/testnet/tx/fcf562b961ff3c6c240687eaf6d3546ae1c830d28abc60fa4d08f9af43262483 |
| Explorer | https://stellar.expert/explorer/testnet/contract/CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT |

Post-deploy smoke test (all against the address above):

| Call | Result |
|---|---|
| `deposit(wave-admin, 10_000_000)` | success, `deposit` event emitted |
| `get_available_funds` | `10_000_000` |
| `get_total_credited` | `0` |
| `get_vesting_reserved` | `0` |
| `get_fixed_shares` | `[]` |
| `has_claimed(1, wave-admin)` | `false` |

The earlier revision is still visible at
`CCC2LP2LOYZOLA2JW4C4K7JMR3TRJZIKHDSQYSFJ3R3MCDJLVBT3PZOC`; it predates the
solvency and TTL fixes and should not be used.

Check that the contract responds before using it:

```bash
stellar contract invoke --id <VAULT_CONTRACT_ID> --network testnet -- get_fixed_shares
```

On a fresh, initialized vault that returns an empty list. There is no view that
returns the admin, oracle or token — they live in instance storage and are only
read by the state-changing paths. If `initialize` never ran, the first
state-changing call returns `NotInitialized` (code 1).

### After deploying

- Fund the vault with `deposit` before any distribution or vesting claim, or the
  token transfers in `withdraw` and `claim_vested` will fail.
- Post the first cycle root from the oracle key with `post_cycle_root`, then run
  the manifest off-chain (splitstream-actions) so contributors can claim.
- Bookkeeping is per-entry with a persistent TTL of `535_680` ledgers (~31 days
  at 5s). Entries are only refreshed when written — see the storage layout in the
  [contract reference](contract-reference.md#storage-layout).

## Dependency and toolchain policy

The repository pins its toolchain in `rust-toolchain.toml` (Rust stable plus
the `wasm32v1-none` target and clippy/rustfmt) and its minimum supported Rust
version is 1.91 (`rust-version = "1.91"` in `Cargo.toml`). `soroban-sdk` is
pinned to `28.0.0` in `contracts/vault/Cargo.toml`; dependabot proposes
updates through `.github/dependabot.yml`. The SDK major and the `stellar-cli`
major must match because the CLI refuses to emit a contract artifact for a
newer SDK major. CI pins `STELLAR_CLI_VERSION: 28.1.0`.

Upgrade procedure:

1. Bump the dependency in `Cargo.toml` and update `Cargo.lock`.
2. Run `cargo check --all-targets`, `cargo test --workspace`, and
   `cargo clippy --all-targets -- -D warnings`.
3. Run `stellar contract build --package splitstream-vault` and compare the
   wasm size with the previous artifact.
4. Open a PR with the licence and MSRV check result. Prefer no new dependency;
   if one is needed, justify it, confirm its licence is Apache-2.0-compatible
   and verify it builds on Rust 1.91. The repository malware scan runs on
   every PR and its output is part of the review.

## Checklist: adding a new entry point

Before changing a public signature, review the frozen surface: error
discriminants, event topic names, Merkle leaf format and storage keys.

Checklist:

- [ ] Add the function to `contracts/vault/src/lib.rs` (or the module it belongs to).
- [ ] Add `require_auth()` for the correct role and `storage::bump_instance`.
- [ ] Add a `SplitStreamError` variant only at the end of `errors.rs` if needed.
- [ ] Add a storage key to `storage.rs` (never rename or remove existing keys).
- [ ] Emit an event and document its topic and payload.
- [ ] Add unit tests in `contracts/vault/src/test.rs`, including the auth matrix test.
- [ ] Update `docs/contract-reference.md` (functions, errors, events, storage) and the ABI snapshot if present.
- [ ] Add a benchmark baseline entry if the function is on a hot path.
- [ ] Update `README.md` and `CHANGELOG.md`.

## Test harness patterns

Tests live in `contracts/vault/src/test.rs` and use `soroban-sdk` testutils.

Register and initialize the contract:

```rust
let env = Env::default();
let admin = Address::generate(&env);
let oracle = Address::generate(&env);
let token = env.register_stellar_asset_contract_v2(admin.clone()).address();
let contract_id = env.register(SplitStreamVault, ());
let client = SplitStreamVaultClient::new(&env, &contract_id);
client.initialize(&admin, &oracle, &token);
```

Prefer explicit `env.mock_auths(&[MockAuth { address, invoke: &MockAuthInvoke {
contract, fn_name, args, sub_invokes: &[] } }])` over `env.mock_all_auths()` when
testing authorization: it proves the exact address and function that passed,
and rejects a different role. `mock_all_auths()` is acceptable only for happy
path tests where auth is not under test.

Set timestamps with `env.ledger().set_timestamp(seconds)` and jump ledgers with
`env.ledger().set_sequence_number(n)` (both from
`soroban_sdk::testutils::Ledger`). Remember the challenge window and sweep
timelock are timestamp seconds, while vesting uses ledger sequence numbers.

Build a test manifest with `build_manifest(&env, &entries)` and look up a proof
with `proof_for(&entries, &contributor)`. Both use the frozen leaf format and
sorted-pair hashing from `merkle.rs`, so a proof that passes in the test passes
on-chain.
