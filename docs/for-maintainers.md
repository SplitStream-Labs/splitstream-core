# For maintainers

The admin-facing operations that live in this contract. All of them are
admin-gated except `distribute_fixed`, which is oracle-gated.

The admin and oracle addresses are set once in `initialize` and cannot be
changed: this contract has no rotation function for either key, and no function
to change the settlement token. Treat both keys as permanent for a deployment.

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

### Custody and backup

The admin key controls disputes, fixed shares, vesting and sweeps; the oracle
key posts roots and triggers fixed distributions. Neither can be changed after
`initialize` in the current contract. For Testnet, keep each key in a separate
Stellar identity used only for that role. For Mainnet, use a hardware-backed or
multi-party signer and document the signer set before deployment; never commit
a secret key to the repository.

### Handover procedure

There is no on-chain rotation entry point in the current contract. Until one is
added, handover means transferring custody of the existing secret to the new
operator:

1. The outgoing operator generates a new local identity for the incoming
   operator and records its public address.
2. Transfer the secret through an encrypted, access-controlled channel and
   confirm the public address matches.
3. Verify the new custodian can sign a harmless read/simulation call and that
   the old device no longer holds the secret.
4. Update the internal key register and record the handover date.
5. File a follow-up issue for any missing on-chain rotation entry point.

### What the admin can and cannot do

The admin can replace a cycle root once inside the 24h window, configure fixed
shares, create vesting schedules, and request/execute/cancel sweeps. A single
transaction cannot execute a sweep immediately: the 72-hour timelock is
enforced by `requested_at`. The admin cannot claim contributor funds, replace a
root after claims start, or sweep funds reserved for credited balances or
vesting.

### Sweep monitoring and 72-hour response window

Alert on every `sweep_requested` event. After a request, contributors have 72
hours to withdraw credited balances and claim vested amounts before
`execute_sweep` can move free funds. Investigate requests that were not
expected and use `cancel_sweep` if compromised; remember overwriting restarts
the clock.

### Admin-key incident checklist

- [ ] Confirm the incident and identify the affected key (admin or oracle).
- [ ] Check recent events: `cycle_root_replaced`, `fixed_shares_configured`,
      `vesting_created`, `sweep_requested`, `sweep_executed`.
- [ ] Cancel any pending sweep if the admin key is suspect.
- [ ] Pause oracle operations; post no new roots until resolved.
- [ ] Notify maintainers and document the transaction hashes.
- [ ] Move to a new deployment if rotation is not available on-chain.

## Verifying the deployed Testnet contract address

1. Fetch the wasm hash from Stellar Expert (contract page, WASM tab) or with
   `stellar contract info --id <VAULT_CONTRACT_ID> --network testnet`.
2. Build locally with `stellar contract build --package splitstream-vault` and
   compare `sha256sum target/wasm32v1-none/release/splitstream_vault.wasm` with
   the on-chain wasm hash.
3. Compare the admin, oracle and token addresses against the table below and
   against `initialize` transaction events. There is no view that returns admin,
   oracle or token directly.
4. No private keys or secrets belong in this document.

| Field | Expected Testnet value |
|---|---|
| Vault contract | `CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT` |
| Token contract | `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC` |
| Admin | `GDTEFWNE6KIWYKU4GIVINPIIQ26E2ZMNCHCQOHFUIEFV3E4UJWVROB54` |
| Oracle | `GAW3G4BHBS37J2V3TBX4FGTIY3JXUF6YG44AAQDRV7QE2KHBEMROMJVX` |

## Upgrades

Follow the [upgrade and migration guide template](upgrades.md) for every
contract upgrade.
