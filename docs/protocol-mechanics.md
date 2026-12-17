# Protocol mechanics

## The cycle lifecycle

A cycle runs through six steps. Steps 3, 5 and 6 happen in this contract; the
rest happen elsewhere.

1. **Contributors open and merge PRs.** *(elsewhere — the project's code repo.)*
2. **The manifest is built.** *(elsewhere — splitstream-actions scores the
   merged PRs and computes the Merkle root over the `(contributor, amount)`
   leaves.)*
3. **`post_cycle_root(cycle_id, root, total_amount)`** — the oracle posts the
   root. Oracle auth. One post per cycle. The cycle enters the challenge window.
4. **The 24-hour challenge window runs.** `CHALLENGE_WINDOW_SECS = 86_400`
   seconds from `posted_at`. Claims are rejected until it elapses; the admin may
   replace the root once (see below).
5. **`credit_claim(contributor, cycle_id, amount, proof)`** — the contributor
   proves their `(address, amount)` against the stored root. Contributor auth.
   On success the amount is credited to a pull-payment balance and the root is
   locked forever.
6. **`withdraw(contributor)`** — the contributor's full balance is transferred
   to them. Contributor auth.

The contract is pull-payment throughout. Steps 5 and 6 are separate calls: a
claim never pushes tokens to a contributor, and the contract never iterates a
contributor list.

## Worked example: a Merkle claim

The leaf format is frozen:

```
leaf = sha256(contributor.to_xdr(env) ++ amount.to_xdr(env))
```

Siblings are hashed in sorted-pair order, so proof order never matters. Both
conventions are computed in `merkle.rs` and must match splitstream-actions
byte-for-byte.

A manifest for cycle `1` with two contributors:

| Contributor | Amount |
|---|---|
| A | 400 |
| B | 600 |
| | **1 000 total** |

1. The oracle calls `post_cycle_root(1, root, 1_000)` at timestamp `t`:
   `CycleInfo { root, total_amount: 1_000, posted_at: t, claims_started: false,
   replaced: false }`.
2. At `t + 86_399` — one second short of the window — A calls
   `credit_claim(A, 1, 400, proof)`. Rejected with `ClaimsNotYetOpen`. The window
   is inclusive: claims open at exactly `t + 86_400`.
3. At `t + 86_400`, A claims 400 with proof `[leaf_hash(B, 600)]`. A's leaf
   hashes with that sibling to the stored root, so A is credited 400 and
   `claims_started` is set to `true` for cycle `1`.
4. B claims 600 with proof `[leaf_hash(A, 400)]`. Credited 600.
5. A calls `withdraw(A)`: balance 400 is zeroed, then 400 tokens are
   transferred. B calls `withdraw(B)`: 600 tokens. Total outflow 1 000, equal to
   `total_amount`.

Note that this contract verifies the proof and pays. It does not compute the
points behind 400 and 600 — that arithmetic lives in splitstream-actions. The
contract does, however, track the cumulative amount claimed per cycle and reject
any claim that would push it above the posted `total_amount`
(`CycleTotalExceeded`, 19), so a root whose leaves sum higher than the total it
was posted with cannot over-pay.

## Worked example: fixed splits and dust

The fixed-split formula is integer basis-point math with truncation toward zero,
applied per recipient and never to a running remainder:

```
share_i = amount * bps_i / 10_000
```

**Two recipients, exact split.** Shares `6_000` and `4_000` bps, amount
`1_000_000` stroops. Each payout is exact: `1_000_000 * 6_000 / 10_000 = 600_000`
and `1_000_000 * 4_000 / 10_000 = 400_000`. Credited total is `1_000_000`, dust
is `0`, and the vault keeps whatever it held before. If the vault held exactly
`1_000_000` and nothing was reserved, `get_available_funds` returns `0` because
both balances are credited liabilities.

**Three recipients with truncation.** Shares `3_333`, `3_333` and `3_334` bps,
amount `100` stroops. Payouts are `100 * 3_333 / 10_000 = 33`, `33` and
`100 * 3_334 / 10_000 = 33`. Credited total is `99`; dust is `1` stroop, which
stays in the vault and is not credited to anyone. If the vault held `100` and
had no other liabilities, `get_available_funds` is `100 - 99 = 1` — the dust is
sweepable free funds.

In both examples the formula is applied independently to each recipient. The
earlier `50/30/20` example with amount `9` credits `4`, `2` and `1` (dust `2` in
the vault). Dust is never redistributed; distribute larger amounts or accept
that the remainder accumulates in the vault.

## Vesting math

Vesting is linear in ledger sequence numbers, not timestamps:

```
elapsed   = min(max(current_ledger - start_ledger, 0), duration_ledgers)
vested    = total * elapsed / duration_ledgers        (integer truncation toward zero)
claimable = max(vested - claimed, 0)
```

`claim_vested` transfers `claimable` directly to the contributor, not into the
pull-payment `Balance`; it does not credit a pull-payment balance and does not
touch `get_balance`.

Worked example: `total = 1_000`, `duration_ledgers = 100`, created at ledger
`100`. At 0% (ledger 100) vested is `0`; at 25% (ledger 125) vested is
`250`; at 50% (ledger 150) vested is `500`; at 100% (ledger 200) vested is
`1_000`. Each claim pays the difference from the prior claim.

Re-creating a schedule preserves `claimed` and resets `start_ledger` to the
current ledger; `total` can never shrink below `claimed` (rejected with
`InvalidAmount`). Example: after claiming `500`, an admin recreates a schedule
with `total = 800`, `duration = 100`. The new schedule remembers `claimed =
500`, starts at zero elapsed, and vests only `800 - 500 = 300` new stroops over
its life; a `total` of `400` is rejected. A zero-duration schedule is rejected
with `InvalidAmount`; an elapsed value above the duration is capped at the
duration, so a schedule never vests more than `total`. Behaviour is proven by
`vesting_releases_linearly_and_transfers_directly`,
`vesting_recreate_preserves_claimed`, `vesting_recreate_below_claimed_is_rejected`
and `vesting_rejects_invalid_params_and_missing_schedule` in
`contracts/vault/src/test.rs`.

## Sweep lifecycle (configurable timelock, 72-hour default)

`request_sweep` records `{to, amount, requested_at}` and captures the unlock
timestamp under the timelock in force. The default is
`SWEEP_TIMELOCK_SECS = 259_200` seconds (72 hours) from
`contracts/vault/src/sweep.rs`; `set_sweep_timelock(secs)` (admin-gated) can
change it but rejects anything below `MIN_SWEEP_TIMELOCK_SECS = 86_400`
seconds (24 hours) with `SweepTimelockTooShort` (20). Changing the timelock
emits `sweep_timelock_changed(old, new)`.

```
t=0 request_sweep -> pending, unlock_at = t + timelock (snapshot)
  |-- request_sweep again: overwrite, timelock restarts at the new requested_at
  |-- cancel_sweep: clear request (idempotent), emit sweep_cancelled(to, amount)
  `-- t >= max(requested_at + timelock, unlock_at snapshot) execute_sweep:
        amount <= balance(vault) - CreditedTotal - VestingReserved
        else InsufficientFreeFunds (18)
        transfer, clear request, emit sweep_executed
```

Lowering the timelock never makes a pending request executable earlier: the
snapshot captured at request time still applies. Raising it extends the wait,
because the current configured timelock is always checked too. `cancel_sweep`
reports the discarded recipient and amount in `sweep_cancelled(to, amount)`
only after the request has been cleared.

`InsufficientFreeFunds` is the liability cap: `CreditedTotal` (all pull-payment
balances) plus `VestingReserved` (`sum(total - claimed)`) are reserved, so a
sweep can only move free funds. Storage TTL matters here: the pending request is
persistent (`SweepRequest`) because temporary storage's ~1-day Mainnet maximum
TTL is shorter than the default 72-hour timelock (and matches the 24-hour
floor). The state diagram complements the
[sequence diagram](#sequence-diagrams); see the
[maintainer runbook](for-maintainers.md#the-sweep-mechanism).

## The challenge window

A posted root is **not** immediately claimable. It is provisional for 24 hours.

**What a dispute looks like.** The oracle posts a root, and maintainers see
something wrong in the cycle it encodes: a merged PR missing, a duplicate
address, a weight that does not match the agreed scoring. No contributor can
have claimed yet, because claims are still closed.

**Who can act.** The admin, and only the admin, via:

```rust
challenge_and_replace_root(cycle_id, new_root, new_total_amount)
```

This is deliberately not oracle-gated. The automated relay posts roots; it cannot
override its own dispute window.

**The checks, in order.** `ClaimsAlreadyStarted` if any claim has succeeded;
`ChallengeWindowClosed` if 24 hours have elapsed since `posted_at`;
`RootAlreadyReplaced` on a second replacement; `CycleNotFound` for an unknown
cycle. Exactly one replacement is allowed.

**The window does not restart.** `posted_at` is preserved through a replacement,
so total dispute time is bounded to 24 hours from the original post. A
replacement at hour 23 leaves one hour.

**After a replacement.** The stored root is the new one, so every claim must
prove against the new manifest. Proofs built for the old root fail with
`InvalidProof`.

**The permanent lock.** The first successful `credit_claim` sets
`claims_started = true`. From that moment `challenge_and_replace_root` is
rejected with `ClaimsAlreadyStarted` — permanently, even if the 24 hours have
not elapsed. One contributor claiming is enough to finalize the root for
everyone.

**The boundary.** The two paths cross cleanly at exactly `t + 86_400`:
replacement requires `elapsed < 86_400`, and claims require
`elapsed >= 86_400`. At that instant replacement is closed and claims are open.

**If you miss the window.** The root is final and no admin call can change it.
There is no per-cycle cancel or re-post — `post_cycle_root` rejects an
already-posted cycle with `CycleAlreadyPosted`. A corrected distribution has to
be posted as a new cycle root, subject to a new 24-hour window. The only other
admin lever over pooled funds is the sweep (configurable timelock, 72-hour
default, below).

## The three settlement strategies

**Merkle-proof claims** — Cycle-based points payouts. The oracle posts a
manifest root with `post_cycle_root` (oracle auth). After the challenge window,
contributors call `credit_claim` (contributor auth) to prove a
`(contributor, amount)` leaf against the stored root and are credited a
pull-payment balance, which they then pull with `withdraw` (contributor auth).
The root is locked by the first successful claim.

**Fixed basis-point waterfalls** — recurring team/community/reserve splits. The
admin calls `configure_fixed_shares` (admin auth) with a share list whose basis
points sum to exactly 10 000, or it is rejected with `InvalidShareTotal`. The
list may hold at most `MAX_FIXED_SHARES = 32` recipients; a longer list is
rejected with `TooManyFixedShares` (21), which bounds the `distribute_fixed`
loop to 32 iterations inside one transaction.
Distributions are triggered by the oracle via `distribute_fixed` (oracle auth)
or manually by the admin via `admin_distribute_fixed` (admin auth). Both credit
each recipient `amount * bps / 10_000` to their pull-payment balance and emit
one event per recipient; they share one internal body and cannot drift. An
empty share list makes a distribution a no-op.

**Linear vesting streams** — maintainer retention rewards. The admin calls
`create_vesting(contributor, total, duration_ledgers)` (admin auth) to create or
re-create a schedule. The contributor calls `claim_vested` (contributor auth) to
claim whatever has newly vested, which is transferred directly rather than
credited to a pull-payment balance. Re-creating a schedule preserves the
already-claimed amount, so a replaced schedule can never pay twice.

## Sequence diagrams

Happy path: deposit, post, wait for the challenge window, claim, withdraw.

```mermaid
sequenceDiagram
    participant Funder
    participant Oracle
    participant Vault
    participant Contributor
    Funder->>Vault: deposit(from, amount)
    Oracle->>Vault: post_cycle_root(cycle_id, root, total)
    Note over Vault: 24h challenge window
    Contributor->>Vault: credit_claim(contributor, cycle_id, amount, proof)
    Vault-->>Contributor: balance credited, claims_started=true
    Contributor->>Vault: withdraw(contributor)
    Vault-->>Contributor: tokens transferred
```
Caption: see the [contract reference](contract-reference.md#public-functions).

Challenge path, including a failed second replacement:

```mermaid
sequenceDiagram
    participant Oracle
    participant Admin
    participant Vault
    Oracle->>Vault: post_cycle_root(cycle_id, old_root, total)
    Admin->>Vault: challenge_and_replace_root(cycle_id, new_root, new_total)
    Vault-->>Admin: root replaced, replaced=true, posted_at unchanged
    Admin->>Vault: challenge_and_replace_root(cycle_id, other_root, other_total)
    Vault-->>Admin: RootAlreadyReplaced (15)
    Note over Vault: first claim sets claims_started=true and locks the root
```
Caption: see the [contract reference](contract-reference.md#errors).

Sweep path with the default 72-hour timelock (24-hour floor):

```mermaid
sequenceDiagram
    participant Admin
    participant Vault
    participant Token
    Admin->>Vault: request_sweep(to, amount)
    Note over Vault: timelock = SWEEP_TIMELOCK_SECS = 259_200s default (min 86_400s)
    Admin->>Vault: execute_sweep()
    Vault->>Vault: check amount <= balance - credited - reserved
    Vault->>Token: transfer(vault, to, amount)
    Vault-->>Admin: sweep_executed, request cleared
```
Caption: see the [contract reference](contract-reference.md#public-functions).
