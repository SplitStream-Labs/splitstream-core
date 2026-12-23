# Changelog

All notable changes to `splitstream-core` are documented here.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **Configurable challenge window.** `initialize` takes a fourth argument,
  `challenge_window_secs: Option<u64>`. `None` keeps the 24h default
  (`DEFAULT_CHALLENGE_WINDOW_SECS = 86_400`); a value outside
  `MIN_CHALLENGE_WINDOW_SECS = 3_600` – `MAX_CHALLENGE_WINDOW_SECS = 2_592_000`
  fails with the new `InvalidChallengeWindow` (28). Claims, root replacement,
  `get_claim_context` and the internal deadline helpers all read the stored
  value; new view `get_challenge_window_secs`. Vaults initialized before this
  change have no stored window and keep 24h.
- Property tests for fixed-split truncation dust: random share tables and
  amounts check every recipient's exact share, that credited plus dust equals
  the distributed amount, and that dust stays below the recipient count.
- `SECURITY.md`: "Incident response: disputed root" runbook with a timeline,
  procedure and a decision matrix for `ClaimsAlreadyStarted`,
  `ChallengeWindowClosed` and `RootAlreadyReplaced`.

### Changed

- **Breaking: one `distribute_fixed` for the admin and the oracle (#1).**
  `distribute_fixed(caller, amount)` accepts the admin or the oracle as
  `caller`; any other address gets `Unauthorized` (3), and `caller` must
  authorize the call. Oracle relays now pass their own address first; admin
  scripts call `distribute_fixed(admin, amount)`. Credits and
  `fixed_distributed` events are unchanged. ADR 0005 supersedes ADR 0003.
- **Breaking for callers of `initialize`:** the new `challenge_window_secs`
  argument must be passed (`None` for the default). With stellar-cli, omit
  `--challenge_window_secs`.

- `configure_fixed_shares` now rejects duplicate recipients with
  `DuplicateRecipient` (20) instead of splitting one address across entries.
- `cycle_posted` now carries `posted_at` in its data payload; the topic tuple
  (`cycle_posted`, `cycle_id`, `root`, `total_amount`) is unchanged.

### Security

- **Merkle proofs are length-capped.** `MAX_PROOF_LEN = 32` (siblings, covering
  up to `2^32` leaves) is exported from `merkle.rs` and re-exported at the crate
  root for SDK clients to mirror. `credit_claim` rejects longer proofs with
  `InvalidProof` before hashing, and `verify_proof` refuses them before its
  loop, so an oversized vector can no longer burn the invocation budget. The
  frozen leaf format and sorted-pair hashing are unchanged.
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

- Side-by-side comparison of the three settlement strategies (Merkle-proof
  claims, fixed basis-point waterfalls, linear vesting streams) in
  [protocol mechanics](docs/protocol-mechanics.md#side-by-side-comparison):
  trigger, auth, timing, pull vs push, liability counter and failure modes,
  plus a "choose this when" paragraph per strategy, linked from the
  [introduction](docs/introduction.md).
- Composite claim-status view `get_claim_status(contributor, cycle_id)`
  returning `ClaimStatus { cycle_posted, claimed, credited_amount, claims_open,
  deadline }` in one read-only call (no TTL bump, no event). An unposted cycle
  is reported explicitly with `cycle_posted = false` and `deadline = 0`.
- Configurable fixed-split dust sink: the admin-gated `set_dust_sink`
  (`Some(address)` / `None`) emits `dust_sink_configured`, rejects the vault's
  own address with `InvalidAmount`, and stores the sink in persistent
  `DustSink`. When set, `distribute_fixed` credits the integer-division
  remainder to the sink's pull-payment balance (so
  `get_total_credited` rises by the credited dust and the sink withdraws it with
  `withdraw`); when unset, dust stays free in the vault unchanged.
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
- **Sweep request visibility.** New read-only view `get_sweep_request()`
  returns the pending `SweepRequestData` (`to`, `amount`, `requested_at`,
  `timelock_secs`) or `None`, and `SweepRequestData::ready_at()` derives the
  earliest executable timestamp as `requested_at + timelock_secs` (never
  stored). The view performs no storage write, emits no event and does not bump
  TTLs; it never exposes a request that has been cancelled or executed.
- **Oracle rotation.** New admin-gated `set_oracle(new_oracle)` replaces the
  oracle key, emits `oracle_changed(old_oracle, new_oracle)` and bumps the
  instance TTL. The old oracle immediately loses authorization for
  `post_cycle_root` and `distribute_fixed`; the new oracle can post any
  unposted cycle, and existing cycle, claim, balance, share, vesting and sweep
  state is preserved.
- **Two-step admin handover.** New admin-gated `transfer_admin(new_admin)`
  records `PendingAdmin` in persistent storage (TTL-extended) and emits
  `admin_transfer_started(admin, new_admin)`; new `accept_admin()` requires the
  pending admin's authorization, swaps the admin, clears the pending entry and
  emits `admin_transfer_accepted(previous_admin, new_admin)`. The old admin
  keeps all powers until acceptance, a second `transfer_admin` overwrites the
  pending admin, and `accept_admin` with nothing pending fails with the new
  appended error `NoPendingAdmin` (26).
- **Contract version view.** New read-only `get_version() -> u32` returns the
  compile-time semantic version packed as `(major << 16) | (minor << 8) | patch`
  (`0x0000_0100` for `0.1.0`), backed by the public `CONTRACT_VERSION_*`
  constants that mirror `contracts/vault/Cargo.toml`. It performs no storage
  write, emits no event and does not bump TTLs.
- Read-only view `get_next_sweep_at()` returns
  `Some(requested_at + timelock_secs)` (the timelock captured in the request,
  via `SweepRequestData::ready_at()`) while a sweep request is pending
  and `None` otherwise (never requested, cancelled or executed).
- Incident switch `set_deposits_paused(bool)`: admin-only, emits
  `deposits_paused_changed`. While paused, `deposit` fails with the new
  `DepositsPaused` (27) error while claims, withdrawals, vesting and sweeps
  keep working. The flag lives in instance storage and the `SECURITY.md`
  incident runbook references it.
- `vesting_created` now carries `previous_claimed` in its topic fields (`0` on
  first creation, the preserved claimed amount on re-creation); the topic name
  is unchanged.
- `fixed_shares_configured` now carries the recipient count and total bps
  (both computed from the validated list) instead of the share list payload;
  a rejected configuration emits nothing.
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
- Repository malware scanner and workflow: `scripts/malware_scan.py` is a
  dependency-free Python scanner run by `.github/workflows/malware-scan.yml`
  on push, pull request (changed files against the base branch) and a weekly
  schedule. It looks for committed binaries, invisible/bidirectional Unicode
  controls, encoded payloads, downloads piped into a shell, eval on decoded
  data, install hooks and `build.rs` network access, Python import hijacks,
  untrusted GitHub event data in workflow `run:` blocks (error) and actions not
  pinned to a full commit SHA (warning), and uploads `malware-report.json` as
  the `malware-report` artifact. Developers should run
  `python3 scripts/malware_scan.py` locally before opening a PR (`--strict`
  makes warnings fail; the workflow fails on errors only), and add reviewed
  exceptions to `.malware-scan-allowlist` as `path:rule # reason` — never
  directories, and always explain the reason in the PR. See
  `docs/security-scanning.md`.

### Changed

- `cancel_sweep` now emits `sweep_cancelled(to, amount)` with the discarded
  recipient and amount, after the request has been cleared. Cancelling with no
  pending request still succeeds and emits nothing.
- `SweepRequestData` gains `timelock_secs`, captured from the configured sweep
  timelock at request time.
- **`credit_claim` returns the credited amount.** The signature is now
  `credit_claim(contributor, cycle_id, amount, proof) -> Result<i128,
  SplitStreamError>`, returning the `amount` credited on success so callers do
  not need a follow-up `get_balance`. Reviewed against the frozen-surface
  rule: the `claim_credited` event payload, the error set and every error path
  are unchanged, and callers that ignore the return value keep working. SDK
  and indexer impact: clients can use the returned `i128` directly (and must
  not read an amount on error); the indexer's event decoding is unaffected
  because the topic tuple is untouched. Documented in
  `docs/contract-reference.md`.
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

### Removed

- `admin_distribute_fixed`: use `distribute_fixed(admin, amount)` (#1).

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
