# For maintainers

The admin-facing operations that live in this contract. All of them are
admin-gated except `distribute_fixed`, which is oracle-gated.

The admin and oracle addresses and the settlement token are set once in
`initialize`. The oracle (CI relay) key can be rotated by the admin with
`set_oracle` (see [Rotating the oracle key](#rotating-the-oracle-key)). The
admin key is handed over with a two-step `transfer_admin` / `accept_admin`
flow (see [Admin key operations runbook](#admin-key-operations-runbook)).
There is no function to change the settlement token.

## Rotating the oracle key

```rust
set_oracle(new_oracle: Address)   // admin auth
```

`set_oracle` replaces the oracle (CI relay) address stored in instance storage.
It is admin-gated, bumps the instance TTL and emits
`oracle_changed(old_oracle, new_oracle)`. Nothing else changes: existing
cycles, credited balances and any pending sweep request are untouched.

After rotation:

- `post_cycle_root` and `distribute_fixed` require the new oracle's signature;
  calls signed by the old oracle fail auth.
- The new oracle can post for any cycle not yet posted immediately — there is
  no timelock or activation delay.
- The admin's powers and the settlement token are unchanged.

Operational checklist:

1. Generate the replacement oracle key pair in the CI secret store and note its
   public address. Keep the old key available until step 5 succeeds.
2. Confirm you hold the admin key (`set_oracle` is admin-only; the oracle cannot
   rotate itself).
3. Simulate `set_oracle(new_oracle)` with the admin source account against the
   target network to catch a typo before submitting.
4. Submit `set_oracle(new_oracle)` and confirm the transaction emits
   `oracle_changed(old_oracle, new_oracle)` with the expected addresses.
5. Confirm the new oracle can post the next unposted cycle (or call
   `distribute_fixed`), and update the relay's CI secret to the new key.
6. Confirm the old key is rejected (`post_cycle_root` now fails auth) and revoke
   it in CI.
7. Spot-check that `get_cycle_info` for an existing cycle, `get_balance` for a
   contributor and `get_sweep_request()` still return their pre-rotation values.
8. Rollback: if the new key is wrong or compromised, repeat steps 2–4 with
   `set_oracle(old_oracle)` while the admin key is still held securely.

## Configuring fixed-share waterfalls

```rust
configure_fixed_shares(shares: Vec<(Address, u32)>)   // admin auth
```

A real, valid split:

```rust
[
  (team_address,    5_000),  // 50.00%
  (community,       3_000),  // 30.00%
  (reserve,         2_000),  // 20.00%
]                            //           = 10_000
```

Rules and gotchas:

- The basis points must sum to **exactly** 10 000, or the call fails with
  `InvalidShareTotal` (9). 9 999 is as invalid as 5 001.
- An empty list sums to 0 and is therefore also rejected. You cannot clear the
  split list once configured — you can only replace it with another list that
  sums to 10 000.
- The call overwrites the previous list in one write. Re-configuring is safe and
  emits `fixed_shares_configured` with the new list.
- `get_fixed_shares()` reads the current list. It returns an empty vector when
  the list was never configured.

Distributing:

| Function | Auth | When to use |
|---|---|---|
| `distribute_fixed(amount)` | oracle | The automated cycle trigger. |
| `admin_distribute_fixed(amount)` | admin | Manual trigger when no oracle key is available. |

Both share one internal body, so they credit identical amounts and emit
identical `fixed_distributed` events. Both reject a non-positive `amount` with
`InvalidAmount`, and both are a no-op when the share list is empty.

Amounts are integer math with truncation per recipient: `amount * bps / 10_000`.
Distributing 9 across 50/30/20 credits 4, 2 and 1 — 7 of the 9 — and the
remaining 2 stay in the vault as reclaimable dust. Distribute amounts large
enough that this is negligible.

Distribution credits pull-payment balances; it does not move tokens. Keep the
vault funded with `deposit` so recipients can `withdraw`.

## Creating vesting schedules

```rust
create_vesting(contributor: Address, total: i128, duration_ledgers: u32)   // admin auth
```

A real schedule, and what it pays:

| Ledger | Elapsed | Vested | `claim_vested` returns |
|---|---|---|---|
| 100 (`start_ledger`) | 0 / 100 | 0 | 0 |
| 150 | 50 / 100 | 500 | 500 |
| 150 (again) | 50 / 100 | 500 | 0 |
| 200 | 100 / 100 | 1 000 | 500 |
| 200 (again) | 100 / 100 | 1 000 | 0 |

That is `total = 1_000`, `duration_ledgers = 100`, created at ledger 100.
Vesting is linear in ledger sequence, and elapsed time is capped at the
duration, so a schedule never vests more than `total`.

Notes:

- `vested` is a global figure, not an increment: `claim_vested` transfers
  `vested - claimed` and records the new `claimed`. A second claim in the same
  ledger returns 0, which is a legitimate state, not an error.
- `claim_vested` transfers directly to the contributor — it does not credit a
  pull-payment balance. Vesting is a separate accounting track from
  `get_balance`.
- Re-creating a schedule **preserves `claimed`**. That is the safety property:
  replacing a schedule can never let a contributor re-claim what they already
  took. Only `total`, `start_ledger` and `duration_ledgers` change, and
  `start_ledger` resets to the current ledger — so a re-created schedule vests
  from scratch while still remembering past claims.
- `total <= 0` or `duration_ledgers == 0` fails with `InvalidAmount`.
- A contributor with no schedule gets `NoVestingSchedule` (17) from
  `claim_vested`, distinct from a zero balance.
- The vault must hold the tokens at claim time. Fund it with `deposit`.

## Disputing a cycle

```rust
challenge_and_replace_root(cycle_id, new_root, new_total_amount)   // admin auth
```

Use it when, after the oracle posted a cycle root, you find a real error in the
points that root encodes — a merged PR missing, a duplicated address, a wrong
weight — and **no one has claimed yet**.

The constraint is a hard 24 hours from the original post (`posted_at`), and one
replacement per cycle:

| Situation | Result |
|---|---|
| Within 24h, no claims yet | Root replaced. `replaced = true`. |
| Second replacement | `RootAlreadyReplaced` (15) |
| 24h elapsed (`elapsed >= 86_400`) | `ChallengeWindowClosed` (14) |
| Any claim has succeeded | `ClaimsAlreadyStarted` (16) — checked first, even after the window closes |
| Unknown `cycle_id` | `CycleNotFound` (5) |

`posted_at` is preserved across a replacement, so the window never restarts.
A replacement at hour 23 leaves you one hour; a replacement at hour 23 of an
already-replaced cycle is rejected outright.

After a replacement the new root governs. Proofs built for the old manifest fail
with `InvalidProof`, so re-publishing the corrected manifest off-chain is part
of the job, not an afterthought.

**If you miss the window,** the root is final. No admin call can change it:
`challenge_and_replace_root` returns `ChallengeWindowClosed`, and
`post_cycle_root` returns `CycleAlreadyPosted` for that cycle. There is no
cancel or re-post per cycle. The corrected distribution has to run as a new
cycle with a new root and its own 24-hour window. The only other lever over
pooled funds is a sweep — which is a blunt, whole-vault instrument, not a
correction.

## The sweep mechanism

The emergency exit for pooled funds, protected by a 72-hour timelock so a
compromised admin key cannot drain the vault in one transaction.

```rust
request_sweep(to: Address, amount: i128)   // admin auth — starts the 72h clock
execute_sweep()                            // admin auth — after 72h
cancel_sweep()                             // admin auth — any time
```

| Step | Behavior |
|---|---|
| `request_sweep` | Registers `{ to, amount, requested_at }`. Rejects `amount <= 0` with `InvalidAmount`. Emits `sweep_requested`. |
| `request_sweep` again | Overwrites the pending request and **restarts the timelock** from the new `requested_at`. |
| `execute_sweep` | Requires `elapsed >= SWEEP_TIMELOCK_SECS = 259_200` (72h) and `amount <=` the vault's free funds. Transfers the amount, clears the request, emits `sweep_executed`. |
| `execute_sweep` before 72h | `SweepNotReady` (10). |
| `execute_sweep` above free funds | `InsufficientFreeFunds` (18). Free funds are the token balance minus `get_total_credited()` and `get_vesting_reserved()` — see `get_available_funds()`. |
| `execute_sweep` with no request | `NoSweepPending` (11). |
| `cancel_sweep` | Clears any pending request, idempotent, emits `sweep_cancelled` only if a request existed. |

The timelock is measured in ledger timestamp seconds, not sequence numbers.

Two things to know before sweeping:

- **The sweep is reserve-aware.** It can only move funds above every
  outstanding `Balance` entry and the outstanding vesting liability. If you
  request more than `get_available_funds()` returns, `execute_sweep` fails with
  `InsufficientFreeFunds` — contributors' `withdraw` and `claim_vested` calls
  can no longer be stranded by a sweep. To release pool funds, distribute or
  settle the liabilities first, then sweep what is left.
- **Only the admin can cancel.** `cancel_sweep` requires the same key that
  calls `execute_sweep`, so the timelock is not a veto anyone else holds. What
  it buys is 72 hours of visibility: contributors can `withdraw` credited
  balances and `claim_vested` accrued amounts before the transfer lands.
  Overwriting a request restarts the clock, which extends that window again.

## Admin key operations runbook

### Custody

- The admin key is the governance key: it gates root replacement, fixed
  shares, vesting, oracle rotation, admin handover and sweeps. Keep it in cold
  or hardware-backed custody with a documented backup.
- The oracle key is the automated CI relay key. It can post roots and trigger
  fixed distributions but cannot move funds or touch admin state. See
  [Rotating the oracle key](#rotating-the-oracle-key).
- Admin moves are two-step (the incoming key must sign `accept_admin`); oracle
  moves are admin-initiated with `set_oracle`. Neither key can be handed to an
  arbitrary address without the admin's signature.

### Handing over the admin key (two-step)

```rust
transfer_admin(new_admin: Address)   // admin auth — propose
accept_admin()                       // pending admin auth — complete
```

`transfer_admin` stores `new_admin` in persistent storage (`PendingAdmin`),
extends its TTL to `PERSISTENT_TTL_LEDGERS` (~31 days) and emits
`admin_transfer_started(current_admin, new_admin)`. The current admin keeps
every power until `accept_admin` succeeds: only the pending admin can call it,
and that call swaps `Admin`, clears `PendingAdmin` and emits
`admin_transferred(old_admin, new_admin)`. Calling `accept_admin` with nothing
pending fails with `NoPendingAdmin` (20). A second `transfer_admin` overwrites
the pending address and restarts its TTL.

Operational checklist:

1. Agree the new admin address with the incoming maintainer out of band and
   verify it byte-for-byte; a wrong pending address is recoverable because the
   old admin still holds power until accept.
2. From the current admin key, submit `transfer_admin(new_admin)` and confirm
   the `admin_transfer_started(current_admin, new_admin)` event carries the
   intended addresses.
3. Have the incoming admin verify they control `new_admin` and can sign for it,
   then submit `accept_admin()` from that key. Confirm the transaction emits
   `admin_transferred(old_admin, new_admin)`.
4. Confirm `accept_admin()` now fails with `NoPendingAdmin` and that the new
   admin can perform an admin-gated call (for example `configure_fixed_shares`
   with the existing list).
5. Confirm the old admin key is rejected for admin-gated calls, then retire it
   from custody and runbooks.
6. If the handover is called off before accept, the current admin simply
   overwrites the pending value or lets it expire; no state other than
   `PendingAdmin` changed.

The pending entry survives ordinary ledger progression because its persistent
TTL is bumped on write (~31 days at 5s ledgers). If it is not accepted within
that window it expires and the transfer must be restarted; cycles, balances and
sweep state are never affected by an admin handover.

### Sweep monitoring and incident response

- Monitor `sweep_requested` events and `get_sweep_request()`. A pending sweep
  is visible for the full 72-hour timelock (`ready_at = requested_at +
  SWEEP_TIMELOCK_SECS`), during which contributors can `withdraw` credited
  balances and `claim_vested` accrued amounts.
- If a sweep is unexpected, the admin can `cancel_sweep()` immediately; it is
  idempotent and emits `sweep_cancelled` when a request existed. `execute_sweep`
  is capped at `get_available_funds()`, so credited balances and vesting
  liability cannot be swept.
- If a root looks wrong inside the 24-hour challenge window and before any
  claim, use `challenge_and_replace_root` once. After the window or after the
  first claim the root is final; post a new cycle instead.
- If an oracle key is suspected compromised, rotate it immediately with
  `set_oracle(new_oracle)` (admin-gated, no timelock) and revoke the old key in
  CI. The old key fails auth for `post_cycle_root` and `distribute_fixed`
  immediately; existing cycles and balances are untouched.
- If the admin key is suspected compromised, hand over to a new admin address
  and cancel any pending sweep you did not authorize. The 72-hour sweep
  timelock is the main delay against a stolen admin key.
- If the contract instance stops responding, see
  [Recovering from a lapsed instance TTL](#recovering-from-a-lapsed-instance-ttl).

## Release checklist

Use this for every release and whenever the contract ABI or storage changes.

- [ ] `CONTRACT_VERSION` in `contracts/vault/src/types.rs` and `version` in
      `contracts/vault/Cargo.toml` are bumped together in the same commit as the
      ABI change (`major` for breaking, `minor` for additive functions or
      events, `patch` for fixes). `get_version()` exposes the constant and
      `test::contract_version::get_version_matches_cargo_toml` fails if the two
      disagree.
- [ ] `CHANGELOG.md` records every public-surface change.
- [ ] Contract reference (`docs/contract-reference.md`) tables for functions,
      events, errors and storage keys match the code, and
      `python3 scripts/check_error_docs.py` passes.
- [ ] Maintainer and developer docs are updated for new operations.
- [ ] Local gates pass: `cargo check --all-targets`,
      `cargo test --all-targets`, `cargo clippy --all-targets -- -D warnings`,
      `stellar contract build --package splitstream-vault`, and
      `python3 -m unittest discover -s scripts -v`.
- [ ] The deployable wasm is built with the pinned `stellar-cli` 28.1.0 and
      within the size budget; for upgrades or storage changes follow
      [the upgrade guide](upgrades.md).
- [ ] The deployed address table is updated and a Testnet smoke test (including
      `get_version`) is recorded.

## Recovering from a lapsed instance TTL

Every state-changing entry point calls `storage::bump_instance`, which extends
the contract instance and code TTL to `INSTANCE_TTL_LEDGERS` (6,311,520
ledgers, about one year at 5 seconds per ledger). A lapsed instance makes
every entry point unreachable. The test
`cycle_root_and_ttl::every_state_change_refreshes_the_instance_ttl` checks
that the bump is present on every state change.

Recovery on Testnet:

1. Check whether the contract still responds:
   `stellar contract invoke --id <VAULT_CONTRACT_ID> --network testnet -- get_fixed_shares`
2. If the instance expired, extend it with the Soroban RPC or a restore
   transaction using `stellar contract extend` against the vault contract ID.
   Restore the contract instance and code entries before calling any state
   change.
3. Confirm the read works again with `get_fixed_shares` and `get_available_funds`.
4. Re-run the sweep/claims checks if the lapse happened during an operation.

Persistent entries (`CycleData`, `CycleClaimed`, `Balance`, `FixedShares`,
`Vesting`, `SweepRequest`, `CycleClaimedTotal`, `PendingAdmin`) have their own
TTL of `PERSISTENT_TTL_LEDGERS` (535,680 ledgers, about 31 days) and expire
independently. If a persistent entry lapses, its accounting data is lost; no
entry in this contract archives expired data. Monitor TTL headroom for the
instance and for active cycles, especially before the 24-hour challenge window
or a 72-hour sweep timelock. Run this Testnet exercise on a rehearsal vault
before relying on it: let a test entry lapse, restore it, and confirm
`get_cycle_info` and `get_balance` return the expected values.
