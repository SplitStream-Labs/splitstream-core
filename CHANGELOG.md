# Changelog

All notable changes to `splitstream-core` are documented here.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- `configure_fixed_shares` now rejects duplicate recipients with
  `DuplicateRecipient` (20) instead of splitting one address across entries.
- `cycle_posted` now carries `posted_at` in its data payload; the topic tuple
  (`cycle_posted`, `cycle_id`, `root`, `total_amount`) is unchanged.

### Security

- **Repository malware scanner and workflow.** `scripts/malware_scan.py` scans
  the checkout for committed binaries, trojan-source Unicode controls, hidden
  base64/hex payloads, pipe-to-shell downloads, `eval` on decoded data,
  build-script network access, Python import hijacks, unpinned workflow actions
  and miner artifacts. `.github/workflows/malware-scan.yml` runs it on push, on
  pull requests (`--changed` against the base branch, with a
  `malware-report` JSON artifact), weekly on `main`, and on manual dispatch;
  rule classes and limits are documented in `docs/security-scanning.md`.
  Developers must run
  `python3 scripts/malware_scan.py --changed origin/main --strict` (or a full
  `--strict` scan) before pushing and fix any finding in their changed files
  rather than silencing it. A reviewed false positive is allowed only via a
  `path:rule # reason` line in `.malware-scan-allowlist`, with the reason
  explained in the PR; never allowlist a directory and keep the file empty
  unless an entry was genuinely reviewed.
- **Sweeps are capped at free funds.** `execute_sweep` now rejects any amount
  above `balance(vault) - CreditedTotal - VestingReserved` with the new
  `InsufficientFreeFunds` (18) error. Previously a 72-hour timelock only delayed
  an admin sweep that would strand contributors' credited balances and unvested
  schedule remaining.
- **Per-cycle over-payment is impossible.** `credit_claim` tracks
  `CycleClaimedTotal(cycle_id)` and rejects a claim that would push cumulative
  claims above the posted `total_amount` with the new `CycleTotalExceeded` (19)
  error.
- **Vesting underflow fixed.** `claim_vested` computes `vested - claimed`
  saturating, so a schedule re-created with a smaller total can no longer
  underflow (the release profile enables `overflow-checks`, so this was a trap)
  — and `create_vesting` now rejects a `total` below the already-claimed amount
  outright.
- **Instance TTL no longer lapses.** Every state-changing entry point
  (`deposit`, `post_cycle_root`, `credit_claim`, `withdraw`, the two fixed-split
  distributions, `claim_vested`) bumps the instance TTL. `Admin`, `Oracle` and
  `Token` live in instance storage, so a lapsed instance made the whole contract
  unreachable.
- `initialize` checks whether it has already run *before* `require_auth`, so a
  second call reports `AlreadyInitialized` rather than trapping on a different
  key.

### Added

- `get_metadata()` read-only view returning a compile-time `ContractMetadata`:
  `name` includes `SplitStreamVault`, `version` is the crate semantic version
  `0.1.0` shared with `get_version()`, and `author` is `SplitStream Labs`. No
  storage access, no auth and no TTL bump.
- Configurable sweep timelock: admin-only `set_sweep_timelock(secs)` with a
  24-hour floor (`MIN_SWEEP_TIMELOCK_SECS = 86_400`, rejected below it with the
  new `SweepTimelockTooShort` error 20), a `get_sweep_timelock()` view and the
  `sweep_timelock_changed(old, new)` event. The default remains 72 hours
  (`SWEEP_TIMELOCK_SECS = 259_200`); each request captures the timelock in
  force when it was made, so changing the setting never shortens an already
  pending request.
- `MAX_FIXED_SHARES = 32` cap on `configure_fixed_shares`, returning the new
  append-only `TooManyFixedShares` error 21 when exceeded. At the cap one
  `distribute_fixed` call was measured at ~2.6M CPU instructions and ~0.72MB
  memory in the SDK test estimator.
 `set_oracle(new_oracle)` swaps the oracle key in
- Two-step admin handover: `transfer_admin(new_admin)` stores a pending admin
  in persistent storage (TTL extended) and emits
  `admin_transfer_started(current_admin, new_admin)`; `accept_admin()` requires
  the pending admin's signature, swaps `Admin`, clears the pending entry and
  emits `admin_transfer_accepted(old_admin, new_admin)`. The old admin keeps its
  powers until the accept call, a second `transfer_admin` overwrites the pending
  address, and accepting with nothing pending returns the new appended
  `NoPendingAdmin` (20) error.
- Admin-gated oracle rotation: `set_oracle(new_oracle)` swaps the oracle key in
  instance storage and emits `oracle_changed(old_oracle, new_oracle)`. The old
  oracle's `post_cycle_root` and `distribute_fixed` calls fail authorization
  immediately, the new oracle can post for unposted cycles right away, and
  cycles, balances and sweep state are untouched. No redeploy needed.
- Read-only `get_sweep_request()` view returning the pending sweep's recipient,
  amount and `requested_at` timestamp, or `None` when nothing is pending
  (including after `cancel_sweep` and `execute_sweep`). The timelock end is
  derived through `SweepRequestData::ready_at()` (`requested_at +
  SWEEP_TIMELOCK_SECS`).
- Redeployed the hardened contract to Testnet at
  `CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT` (admin
  `GDTEFWNE6KIWYKU4GIVINPIIQ26E2ZMNCHCQOHFUIEFV3E4UJWVROB54`, oracle
  `GAW3G4BHBS37J2V3TBX4FGTIY3JXUF6YG44AAQDRV7QE2KHBEMROMJVX`, native XLM SAC),
  built with `stellar-cli` 28.1.0 and smoke-tested with a deposit plus the
  read-only views. Supersedes
  `CCC2LP2LOYZOLA2JW4C4K7JMR3TRJZIKHDSQYSFJ3R3MCDJLVBT3PZOC`.
- Deterministic property/fuzz suite (`contracts/vault/src/property_test.rs`):
  random manifests (1–32 leaves) for proof soundness and tamper rejection, plus
  randomised vesting walks asserting the linear formula, monotonicity, the
  `total` ceiling and the vault accounting identity. Suite: 44 tests.
- Liability ledger: `CreditedTotal` and `VestingReserved` in instance storage,
  maintained transactionally with every balance write, plus the read-only views
  `get_total_credited`, `get_vesting_reserved` and `get_available_funds`.
- One-call liability view: `get_liabilities()` returns a `Liabilities` struct
  with `credited_total`, `vesting_reserved` and their saturating `total`,
  matching `get_total_credited()` and `get_vesting_reserved()` in a single
  read-only call with no TTL bump.
- Three solvency regression tests (`test::solvency`) and a vesting-recreation
  guard test; the suite is now 40 tests.

- Unified documentation site (`mkdocs.yml`, `docs-hub/`, `scripts/assemble_docs.py`)
  that merges the docs of `splitstream-core`, `splitstream-actions`, and
  `splitstream-sdk-cli` into one GitHub Pages site, deployed by
  `.github/workflows/docs.yml`.
- Cross-repo [architecture page](docs-hub/architecture.md) documenting the three
  frozen interfaces (Merkle leaf format, payout-manifest schema, contract ABI).
- Issue templates, a PR template with the vault non-negotiables checklist,
  `CODEOWNERS` for protocol-critical files, and Dependabot configuration.
- `rust-toolchain.toml` and `.editorconfig`; `CHANGELOG.md`.

### Changed

- `cancel_sweep` now emits `sweep_cancelled(to, amount)` with the discarded
  recipient and amount, after the request has been cleared. Cancelling with no
  pending request still succeeds and emits nothing.
- `SweepRequestData` gains `timelock_secs`, captured from the configured sweep
  timelock at request time.
- Dependencies and tooling aligned on `soroban-sdk` 28.0.0 and `stellar-cli`
  28.1.0 (CI previously pinned CLI 27.1.0 while Cargo resolved SDK 28.0.0, and
  the docs still advertised 27.0.6). SDK 28 refuses to emit a contract artifact
  from an older CLI.
- Documentation links now point at the unified GitHub Pages site instead of the
  per-repo GitBook spaces.
- Corrected the declared minimum Rust version from 1.84 to 1.91, the MSRV
  declared by `soroban-sdk` 27.0.6, in `Cargo.toml` and the docs.
- Repository URLs updated from the personal account to the `SplitStream-Labs`
  organisation.

## [0.1.0] - 2026-09-08

### Added

- `SplitStreamVault` Soroban contract: one-time `initialize`, `deposit`, and
  read-only views (`get_balance`, `get_cycle_info`, `has_claimed`,
  `get_vesting`, `get_fixed_shares`).
- Merkle-proof claims: `post_cycle_root`, `challenge_and_replace_root`, and
  `credit_claim` with the 24-hour challenge window, single-replacement rule, and
  `claims_started` lockout; `withdraw` as a checks-effects-interactions pull
  payment.
- Fixed basis-point splits: `configure_fixed_shares`, `distribute_fixed`
  (oracle), and `admin_distribute_fixed` (admin) over a shared internal body.
- Linear vesting: `create_vesting` and `claim_vested` (with a dedicated
  `NoVestingSchedule` error).
- Timelocked treasury sweeps: `request_sweep`, `execute_sweep`, `cancel_sweep`
  behind a 72-hour timelock.
- Persistent-storage TTL management (`storage::bump_persistent`) and instance
  TTL bumps on admin-gated calls.
- Test suite covering deposits and pull-payment claims, Merkle verification
  (including golden fixtures), challenge-window boundaries and lockouts,
  fixed-split/vesting/sweep timelocks, and per-address authorization.
- CI workflow running `cargo check`, `cargo test`, `cargo clippy -D warnings`,
  and `stellar contract build`.

[Unreleased]: https://github.com/SplitStream-Labs/splitstream-core/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/SplitStream-Labs/splitstream-core/releases/tag/v0.1.0
