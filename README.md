<p align="center">
  <img src="assets/splitstream-banner.svg" alt="SplitStream banner" width="700" />
</p>

# SplitStream

[![CI](https://github.com/SplitStream-Labs/splitstream-core/actions/workflows/ci.yml/badge.svg)](https://github.com/SplitStream-Labs/splitstream-core/actions/workflows/ci.yml)
[![Docs](https://img.shields.io/badge/docs-splitstream--labs.github.io-blue)](https://splitstream-labs.github.io/splitstream-core/)
[![Soroban SDK](https://img.shields.io/badge/soroban--sdk-28.0.0-blue)](https://crates.io/crates/soroban-sdk)
[![Network](https://img.shields.io/badge/network-testnet-orange)](https://stellar.expert/explorer/testnet/contract/CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT)
[![License](https://img.shields.io/github/license/SplitStream-Labs/splitstream-core)](LICENSE)

**[📖 Documentation](https://splitstream-labs.github.io/splitstream-core/)** · [Testnet Explorer](https://stellar.expert/explorer/testnet/contract/CCC2LP2LOYZOLA2JW4C4K7JMR3TRJZIKHDSQYSFJ3R3MCDJLVBT3PZOC) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md)

**SplitStreamVault** is a Soroban smart contract that pools funds (a single
SEP-41 token per deployment — USDC or native XLM SAC) and settles them to
contributors via three strategies:

1. **Merkle-proof claims** — Cycle-based points payouts. The oracle posts a
   payout-manifest root per cycle; after a 24-hour dispute window contributors
   claim by proving a `(contributor, amount)` leaf against the root and are
   credited a pull-payment balance they withdraw themselves.
2. **Fixed basis-point waterfalls** — recurring team/community/reserve splits.
   The admin configures a share list summing to exactly 10,000 bps and the
   oracle (or admin, manually) triggers distributions.
3. **Linear vesting streams** — maintainer retention rewards, paid directly on
   claim.

The contract is pull-payment throughout: it never loops over an unbounded
contributor list in a single transaction.

> **Part of SplitStream** — this repo is one of three: **splitstream-core** (this
> repo, the Soroban vault contract that holds and settles the funds),
> [splitstream-actions](https://github.com/SplitStream-Labs/splitstream-actions)
> (the GitHub→chain bridge that computes each cycle's payout manifest and
> relays its Merkle root on-chain), and
> [splitstream-sdk-cli](https://github.com/SplitStream-Labs/splitstream-sdk-cli)
> (the client SDK and CLI contributors claim with and maintainers simulate and
> report with). All three are documented together on the
> **[unified docs site](https://splitstream-labs.github.io/splitstream-core/)**.

## How the pieces fit

```mermaid
flowchart LR
    GH["Merged PRs\n(GitHub org)"] --> ACT["splitstream-actions\ncount → manifest → Merkle root"]
    ACT -->|"post_cycle_root"| CORE["splitstream-core\nSoroban vault"]
    CORE -->|"24h dispute window"| READY["Claims open"]
    READY -->|"proof + withdraw"| SC["splitstream-sdk-cli\nclaim, simulate, status"]
    SC --> WALLET["Contributor wallet"]
```

The contract never knows about GitHub, points, or issue counts — it only
verifies `(address, amount)` pairs against a committed root and pays them. The
full cross-repo design is on the
[architecture page](https://splitstream-labs.github.io/splitstream-core/architecture/).

## The challenge-window mechanism

A posted cycle root is **not immediately claimable**. Maintainers have a
challenge window — 24 hours by default (`DEFAULT_CHALLENGE_WINDOW_SECS = 86_400`),
configurable once at `initialize` — to catch a bad points
calculation and correct it on-chain, **once**, via
`challenge_and_replace_root` — before any contributor can extract funds against
it. Once the first claim succeeds, the root is final: replacement is rejected
after `claims_started` is set, and the window itself is bounded to one window
length from the original post (replacement never restarts it). If a root is
disputed, follow the
[disputed root runbook](SECURITY.md#incident-response-disputed-root).

## Documentation

The **[unified docs site](https://splitstream-labs.github.io/splitstream-core/)**
merges the documentation of all three repos into one place, rebuilt from each
repo's `main` on every change:

| Section | Covers |
|---|---|
| [Overview & Architecture](https://splitstream-labs.github.io/splitstream-core/architecture/) | How the three repos fit together and the frozen cross-repo interfaces. |
| [splitstream-core](https://splitstream-labs.github.io/splitstream-core/core/introduction/) | Protocol mechanics, the full contract reference, maintainer operations, and the developer guide. |
| [splitstream-actions](https://splitstream-labs.github.io/splitstream-core/actions/introduction/) | The GitHub→chain bridge and the payout-manifest format. |
| [splitstream-sdk-cli](https://splitstream-labs.github.io/splitstream-core/sdk-cli/introduction/) | The SDK and CLI reference for contributors and maintainers. |

## Verify a release wasm before deploying

Release wasm artifacts carry a Sigstore build-provenance attestation (no
long-lived signing key) and a published SHA-256 hash. Verify both before
deploying:

```bash
gh attestation verify splitstream_vault.wasm --repo SplitStream-Labs/splitstream-core
sha256sum -c splitstream_vault.wasm.sha256
```

The hash, commit SHA and CI run id are recorded in the release notes and
recoverable from the attestation. Reproduce the hash locally with the commands
in the developer guide.


Rust 1.91+ is required (the `wasm32v1-none` target). Pinned SDK:
`soroban-sdk = "28.0.0"`, built with `stellar-cli` 28.1.0 (do not use release
candidates).

```bash
# Tests (soroban-sdk testutils; no network needed)
cargo test --workspace

# Lint
cargo clippy --all-targets -- -D warnings

# Deployable wasm — build with stellar-cli, never `cargo build` for the crate
stellar contract build --package splitstream-vault
# artifact: target/wasm32v1-none/release/splitstream_vault.wasm (~20 KB)
# size budget: 25600 bytes (CI fails above this)
```

CI (`.github/workflows/ci.yml`) runs `cargo check`, `cargo test`,
`cargo clippy -D warnings`, and `stellar contract build` on every push and PR
to `main`, plus a `python script tests` job
(`python3 -m unittest discover -s scripts -v`). A second workflow
(`.github/workflows/malware-scan.yml`) runs
`python3 scripts/malware_scan.py` on every push, on every PR, and weekly on
`main`; see [SECURITY.md](./SECURITY.md#repository-malware-scan).

## Storage design

`Admin`, `Oracle`, `Token`, `SweepTimelock`, `CreditedTotal`,
`VestingReserved` and `DepositsPaused` live in **instance** storage; the
instance TTL is bumped on *every* state-changing entry point, not just the
admin-gated ones, because a lapsed instance is unreachable at all. `CycleData`,
`CycleClaimed`, `CycleClaimedTotal`, `Balance`, `FixedShares`, `Vesting`,
`SweepRequest` and `PendingAdmin` live in **persistent** storage; every write
extends the entry TTL in the same call (`storage::bump_persistent`) — a missing
`extend_ttl` is the classic Soroban bug where accounting silently expires.

`CreditedTotal` and `VestingReserved` are the vault's **liability ledger**: they
track everything it owes contributors (outstanding pull-payment balances plus
unvested schedule remaining). `execute_sweep` will only move funds above that
line, so an admin sweep can never strand a claim the vault already owes. See
`get_available_funds`.

## Contract functions

| Function | Auth | Purpose |
|---|---|---|
| `initialize(admin, oracle, token, challenge_window_secs)` | admin | One-time setup; stores admin/oracle/SEP-41 token and the challenge window. `challenge_window_secs` is `Option<u64>`: `None` keeps the 24h default; a value outside 3,600–2,592,000 (1h–30d) returns `InvalidChallengeWindow` (28). |
| `deposit(from, amount)` | from | Pulls `amount` of the token into the vault. |
| `post_cycle_root(cycle_id, root, total_amount)` | oracle | Posts a payout-manifest root; one post per cycle. |
| `challenge_and_replace_root(cycle_id, new_root, new_total_amount)` | admin | Replaces the root within the dispute window (once). |
| `credit_claim(contributor, cycle_id, amount, proof)` | contributor | Verifies the Merkle proof and credits the claimable balance; returns the credited `i128`. |
| `withdraw(contributor)` | contributor | Pays out the claimable balance (checks-effects-interactions). |
| `configure_fixed_shares(shares)` | admin | Sets the bps split list (must sum to 10_000, at most `MAX_FIXED_SHARES = 32` recipients; over the cap returns `TooManyFixedShares`). |
| `distribute_fixed(caller, amount)` | admin or oracle (`caller`) | Credits each recipient `amount * bps / 10_000`. `caller` must be the admin or the oracle and must authorize; any other address gets `Unauthorized`. |
| `create_vesting(contributor, total, duration_ledgers)` | admin | Creates/re-creates a linear vesting schedule (preserves `claimed`). |
| `claim_vested(contributor)` | contributor | Claims newly vested tokens, transferring them directly. |
| `request_sweep(to, amount)` | admin | Registers a sweep request, starting the configured timelock (default 72h; captured into the request). |
| `execute_sweep()` | admin | Executes the sweep once the request's timelock has elapsed. |
| `cancel_sweep()` | admin | Clears a pending sweep request (idempotent); emits `sweep_cancelled(to, amount)` only when one existed. |
| `set_sweep_timelock(secs)` | admin | Updates the sweep timelock (24h floor, `MIN_SWEEP_TIMELOCK_SECS = 86_400`; below it returns `SweepTimelockTooShort`). Pending requests keep their original timelock. |
| `set_oracle(new_oracle)` | admin | Rotates the oracle key; emits `oracle_changed` and immediately revokes the old oracle. |
| `transfer_admin(new_admin)` | admin | Starts a two-step admin handover by recording the pending admin. |
| `accept_admin()` | pending admin | Accepts a pending handover; swaps the admin, clears the pending entry, emits `admin_transfer_accepted`. |
| `set_deposits_paused(paused)` | admin | Incident switch: pauses/unpauses new deposits; claims, withdrawals, vesting and sweeps keep working. |
| `get_balance(contributor)` / `get_cycle_info(cycle_id)` / `has_claimed(cycle_id, contributor)` / `get_vesting(contributor)` / `get_fixed_shares()` | — | Read-only views. |
| `get_sweep_request()` | — | Pending sweep request (`to`, `amount`, `requested_at`, `timelock_secs`) or `None`. |
| `get_sweep_timelock()` | — | Configured sweep timelock in seconds (72h default). |
| `get_metadata()` | — | Compile-time contract identity: `name` (`"SplitStreamVault"`), `version` (semantic version, shared with `get_version()`), `author`. No storage, no TTL bump. |
| `get_vesting_remaining(contributor)` / `get_fixed_share(recipient)` | — | Read-only lookups: `total - claimed` (0 with no schedule) and a recipient's basis points (`None` when unconfigured or absent). |
| `get_challenge_window_secs()` | — | Challenge window in seconds; 86,400 when the vault never stored one (deployments from before this setting). |
| `get_admin()` / `get_oracle()` | — | Stored admin and oracle addresses; `NotInitialized` (1) before `initialize`. |
| `get_total_credited()` / `get_vesting_reserved()` | — | Outstanding liabilities: credited balances and unvested schedule remaining. |
| `get_liabilities()` | — | Both liabilities and their saturating `total` in one read-only call. |
| `get_available_funds()` | — | Tokens the vault holds above its liabilities — the maximum a sweep can move. |
| `get_next_sweep_at()` | — | Earliest timestamp the pending sweep can execute; `None` when nothing is pending. |
| `get_version()` | — | Contract version packed as `(major << 16) | (minor << 8) | patch`. |

The [contract reference](https://splitstream-labs.github.io/splitstream-core/core/contract-reference/)
documents every parameter, event, and error discriminant, including the
[authorization table](https://splitstream-labs.github.io/splitstream-core/core/contract-reference/#authorization)
with the required signer for every function.

## Deployed — Testnet

Current deployment of the hardened contract, built with
`stellar-cli` 28.1.0 from the `main` revision and initialized on Testnet:

| | |
|---|---|
| Vault contract | `CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT` |
| Token contract | `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC` (native SAC) |
| Admin | `GDTEFWNE6KIWYKU4GIVINPIIQ26E2ZMNCHCQOHFUIEFV3E4UJWVROB54` |
| Oracle | `GAW3G4BHBS37J2V3TBX4FGTIY3JXUF6YG44AAQDRV7QE2KHBEMROMJVX` |
| Explorer | https://stellar.expert/explorer/testnet/contract/CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT |
| Network | Test SDF Network ; September 2015 (Testnet) |

Smoke-tested after initialization: `deposit` of 10,000,000 stroops succeeded and
`get_available_funds` returned `10_000_000` with both liabilities at `0`.

The previous revision was deployed at
`CCC2LP2LOYZOLA2JW4C4K7JMR3TRJZIKHDSQYSFJ3R3MCDJLVBT3PZOC` and is superseded by
the address above.

## Repository layout

```
contracts/vault/src/
├── lib.rs         # #[contract] + #[contractimpl] entry points
├── storage.rs     # DataKey enum + typed get/set helpers with TTL bumps
├── types.rs       # CycleInfo, VestingData, SweepRequestData, ContractMetadata
├── errors.rs      # #[contracterror] SplitStreamError
├── merkle.rs      # leaf hashing + sorted-pair proof verification
├── claims.rs      # credit_claim, withdraw
├── fixed_split.rs # configure_fixed_shares, distribute_fixed
├── vesting.rs     # create_vesting, claim_vested
├── sweep.rs       # request/execute/cancel sweep, set_sweep_timelock
└── test.rs        # one test module per feature

docs/              # this repo's documentation (merged into the unified site)
docs-hub/          # landing page + cross-repo architecture page for the site
scripts/
├── assemble_docs.py    # merges the three repos' docs for the unified MkDocs site
├── check_error_docs.py # checks the error table covers every SplitStreamError variant
├── malware_scan.py     # scans the checkout for malware and supply-chain tampering
└── testnet_snapshot.sh # creates a Testnet rehearsal vault state and prints a JSON summary
```

See the [developer guide](docs/developer-guide.md#repository-scripts) for each
script's usage, expected output, and which CI workflow runs it.

## Design decisions & known deviations

These are deliberate, documented decisions (each noted in its commit message):

Each decision is recorded as an ADR: [pull payments](docs/adr/0001-pull-payments.md),
[admin-only root replacement](docs/adr/0002-admin-only-root-replacement.md),
[oracle/admin distribution split](docs/adr/0003-oracle-admin-distribution-split.md),
[persistent sweep request](docs/adr/0004-persistent-sweep-request.md).

- **Sweeps are capped at free funds.** `execute_sweep` compares the requested
  amount against the token balance minus `CreditedTotal` and
  `VestingReserved`, and fails with `InsufficientFreeFunds` otherwise. Without
  it a 72-hour timelock only delays draining funds that are already owed.
- **Fixed shares are capped at 32 recipients.** `configure_fixed_shares`
  rejects more than `MAX_FIXED_SHARES = 32` recipients with
  `TooManyFixedShares` (error 21), because `distribute_fixed` loops over the
  list in one transaction and an unbounded list could exceed the transaction
  budget. At the cap one distribution was measured at ~2.6M CPU instructions
  and ~0.72MB memory in the SDK test estimator, well within budget.
- **The sweep timelock is configurable with a 24-hour floor.** The default
  stays `SWEEP_TIMELOCK_SECS = 259_200` (72h); `set_sweep_timelock` (admin)
  accepts values `>= MIN_SWEEP_TIMELOCK_SECS = 86_400` (24h) and emits
  `sweep_timelock_changed(old, new)`. Each request captures the timelock in
  force when it was made, so lowering the setting never shortens a pending
  request's remaining wait.
- **The challenge window is set once, at `initialize`.** `initialize` takes
  `challenge_window_secs: Option<u64>`; `None` keeps
  `DEFAULT_CHALLENGE_WINDOW_SECS = 86_400` (24h), and an explicit value must lie
  between `MIN_CHALLENGE_WINDOW_SECS = 3_600` (1h) and
  `MAX_CHALLENGE_WINDOW_SECS = 2_592_000` (30d), or the call fails with
  `InvalidChallengeWindow` (28). There is no setter: changing the window after
  roots are posted would move live claim deadlines. A vault deployed before the
  setting existed has no stored value and reads 24h, so its behaviour is
  unchanged. Below 1h a maintainer cannot realistically review a root; above
  30d contributors wait longer than a payout cycle.
- **`SweepRequest` is persistent, not temporary.** Temporary entries have a
  Mainnet max TTL of 17,280 ledgers (~1 day), shorter than the 72-hour sweep
  timelock — a request there would expire before it could execute.
- **`distribute_fixed` takes the caller as an argument.** The SDK has no
  caller-introspection API, and a failed `require_auth` aborts the invocation,
  so the contract cannot try the oracle and fall back to the admin. Instead the
  caller names itself: `distribute_fixed(caller, amount)` rejects any address
  that is neither the admin nor the oracle with `Unauthorized`, then requires
  `caller`'s own authorization. One function serves the automated (oracle) and
  manual (admin) triggers (ADR 0005, which supersedes ADR 0003's two-function
  split).
- **Fixed-split rounding dust is observable.** If integer basis-point division
  leaves an uncredited remainder, `distribute_fixed` emits
  `fixed_split_dust(dust, amount)`; exact splits emit no dust event. This
  reports the retained remainder without changing recipient credits or vault
  accounting.
- **`claim_vested` with no schedule returns `NoVestingSchedule`** (error 17) —
  a dedicated variant so downstream SDKs can distinguish "no schedule" from
  "no balance".
- **`credit_claim` returns the credited amount.** The return type is
  `Result<i128, SplitStreamError>`; the `claim_credited` event and every error
  path are unchanged. The change is additive for callers (ignoring the return
  value still works) and is recorded in the CHANGELOG.
- **Read-only views never touch TTL or events.** `get_vesting_remaining`,
  `get_fixed_share`, `get_admin` and `get_oracle` only read stored state;
  `get_admin`/`get_oracle` return `NotInitialized` (1) before `initialize`.
- **Event topic names are full `Symbol`s** (e.g. `"claim_credited"`,
  `"cycle_root_replaced"`) via the (deprecated-but-supported)
  `Events::publish` API, preserving the frozen topic names from the spec.

See the [admin key operations runbook](docs/for-maintainers.md#admin-key-operations-runbook)
for custody, handover, sweep monitoring and incident response.

## Contributing

Contributions are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md) for the
build/test workflow and PR expectations, and [SECURITY.md](SECURITY.md) for
the security model and responsible-disclosure process. Found a bug or have a
feature idea? [Open an issue](https://github.com/SplitStream-Labs/splitstream-core/issues/new/choose).

## Contributors

[![Contributors](https://contrib.rocks/image?repo=SplitStream-Labs/splitstream-core)](https://github.com/SplitStream-Labs/splitstream-core/graphs/contributors)

## Community

- 💬 **GitHub Issues** — bug reports, feature requests, and design discussion
- 🔒 **Security** — report vulnerabilities privately per [SECURITY.md](SECURITY.md)

## Socials

- 🗨️ **Discord** — https://discord.gg/DzSUheDtQ
- 📢 **Telegram** — https://t.me/+zOMeL6fD6uY1ODhk

## Maintainers

<table>
  <tr>
    <td align="center">
      <a href="https://github.com/Oyinkans0la12">
        <img src="https://github.com/Oyinkans0la12.png" width="100" alt="Oyinkans0la12" />
      </a>
      <br />
      <strong>Oyinkans0la12</strong>
      <br />
      Smart Contract Engineer
      <br />
      <a href="https://github.com/Oyinkans0la12">GitHub</a>
    </td>
    <td align="left">
      <strong>Contact</strong>
      <br />
      <a href="https://github.com/SplitStream-Labs/splitstream-core/issues">GitHub Issues</a> — primary channel for bugs, feature requests, and design discussion
      <br />
      🔒 For vulnerabilities, use a <a href="https://github.com/SplitStream-Labs/splitstream-core/security/advisories/new">private security advisory</a> per SECURITY.md
    </td>
  </tr>
</table>

## License

This project is licensed under the MIT License — see [LICENSE](./LICENSE) for details.

[splitstream-actions]: https://github.com/SplitStream-Labs/splitstream-actions
[splitstream-sdk-cli]: https://github.com/SplitStream-Labs/splitstream-sdk-cli
