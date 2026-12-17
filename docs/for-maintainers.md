# For maintainers

The admin-facing operations that live in this contract. All of them are
admin-gated except `distribute_fixed`, which is oracle-gated.

For failure behaviour — oracle offline, lost admin key, token paused or
blacklisting, instance/persistent TTL lapse and RPC outage — see the
[what happens when](#what-happens-when) table at the end of this page. It
states the user-visible effect and the recovery action for each, and says
plainly where no recovery exists in this release.

The admin and oracle addresses are set in `initialize`, and both can be rotated
afterward: `set_oracle(new_oracle)` rotates the oracle key, and
`transfer_admin(new_admin)` + `accept_admin()` hand the admin role over in two
steps. The settlement token cannot be changed for a deployment.

## Oracle key operations runbook

The oracle is the operational trust anchor: it is the only key that can call
`post_cycle_root` (post a cycle's payout-manifest root) and `distribute_fixed`
(trigger a fixed-share distribution). Its trust boundaries are defined in
[SECURITY.md](../SECURITY.md#threat-model); the calls, events and error codes
it touches are in the [contract reference](contract-reference.md#public-functions).

### Custody

| Control | Rule |
|---|---|
| Key type | A dedicated Stellar keypair used only as this deployment's oracle. Never the admin key, never a contributor wallet, never a treasury deposit key. |
| Storage | Production runs from the CI secret store used by the splitstream-actions root relay (a repository/organization Actions secret, injected only into the relay job). Manual Testnet runs use a separate, low-value Testnet identity. |
| Who can use it | The relay workflow (via the CI secret) and the named oracle operators, and no one else. The admin key is held separately, by maintainers, so no single credential can both post and replace a root. |
| Audit trail | Every oracle call is an on-chain transaction from the oracle address emitting `cycle_posted` or `fixed_distributed`. `initialized` records the oracle address once at deployment. CI run history, gitleaks secret scanning (`.github/workflows/security.yml`) and the [security scanning page](security-scanning.md) cover accidental exposure. |
| Never | Commit the secret, paste it into an issue/PR/chat, bake it into a script, share it with the admin key holder, or reuse the `initialize` admin identity as the oracle identity. |

Hardware key or CI secret: on Testnet or for a manual relay, keep the oracle
key on a hardware wallet / the machine's keyring (`stellar keys`, referenced as
`ORACLE_IDENTITY` in `scripts/testnet_snapshot.sh`); in production, prefer the
CI secret so the key exists only for the duration of the relay job and never on
a laptop.

### Rotation

**There is no rotation entry point at this revision.** `Oracle` is written once
by `initialize` and no public function updates it (`contracts/vault/src/lib.rs`
has no `set_oracle`/`rotate_oracle`, and `storage.rs` exposes no writer after
initialization). When a rotation entry point is added, this runbook must name
it here (function name, required auth and the event it emits) before it is
used.

Until then, rotating the oracle key means replacing the deployment. Each step
names who signs it:

1. **Generate the new oracle keypair** — oracle operator, off-chain. Record the
   public address; the secret goes straight into the CI secret store.
2. **Build and deploy a fresh vault** — signed by the admin identity:
   `stellar contract build --package splitstream-vault`, then
   `stellar contract deploy --wasm target/wasm32v1-none/release/splitstream_vault.wasm --source-account <admin> --network testnet`.
3. **Initialize it** — signed by the admin (`admin.require_auth()`):
   `initialize(admin, new_oracle, token)`. Emits `initialized(admin, oracle, token)`.
   Use the same SEP-41 token as the old vault; the token is fixed per deployment.
4. **Fund the new vault** — signed by the funding account (`from.require_auth()`):
   `deposit(from, amount)`.
5. **Repoint the CI relay secret** to the new oracle key — CI secret
   administrator. The old secret is disabled in the same change.
6. **Verify** — oracle signs the first `post_cycle_root` on the new vault and the
   relay confirms the `cycle_posted` event. Check the new vault answers the
   read-only views (`get_available_funds`, `get_fixed_shares`); there is no view
   that returns the stored admin/oracle/token, so confirm the `initialized`
   event emitted by `initialize` (it carries `admin`, `oracle` and `token`).
7. **Retire the old vault** — delete the old oracle secret. The old vault still
   has the old oracle address hard-wired (there is no on-chain revoke) but the
   old oracle cannot sweep or withdraw. Settle outstanding claims, then the
   admin can move free funds with `request_sweep` / `execute_sweep` after the
   72-hour timelock; there is no `migrate` entry point in this revision.

The calls for steps 2–4 and 6, with the signing identity on `--source-account`:

```bash
# Steps 2-3 — deploy and initialize a fresh vault (admin signs both)
stellar contract deploy \
  --wasm target/wasm32v1-none/release/splitstream_vault.wasm \
  --source-account <admin> --network testnet
stellar contract invoke --id <NEW_VAULT_ID> --source-account <admin> --network testnet -- \
  initialize \
    --admin <ADMIN_ADDRESS> \
    --oracle <NEW_ORACLE_ADDRESS> \
    --token <TOKEN_ID>

# Step 4 — fund the new vault (the funding account signs)
stellar contract invoke --id <NEW_VAULT_ID> --source-account <funder> --network testnet -- \
  deposit --from <FUNDER_ADDRESS> --amount <AMOUNT>

# Step 6 — first root from the new oracle (new oracle signs)
stellar contract invoke --id <NEW_VAULT_ID> --source-account <new-oracle> --network testnet -- \
  post_cycle_root --cycle_id <NEXT_CYCLE_ID> --root <ROOT_HEX> --total_amount <TOTAL>
```

Rehearse steps 1–6 on Testnet with `scripts/testnet_snapshot.sh` (required
env: `ADMIN_IDENTITY`, `ORACLE_IDENTITY`, and either `VAULT_ID` or
`DEPLOY_WASM=1`; see the
[developer guide](developer-guide.md#repository-scripts)).

### If the oracle key leaks

What the attacker **can** do with the oracle key:

- Call `post_cycle_root(cycle_id, root, total_amount)` for any `cycle_id` not
  yet posted, with an arbitrary root and total. This moves no tokens by
  itself: claims are rejected for 24 hours (`ClaimsNotYetOpen`, 13), the admin
  can replace the root once inside that window (`challenge_and_replace_root`,
  admin-only), the first claim locks the root, and cumulative claims are capped
  at `total_amount` (`CycleTotalExceeded`, 19).
- Call `distribute_fixed(amount)`, which credits the **already configured**
  fixed-share recipients `amount * bps / 10_000` to their pull-payment
  balances. The attacker cannot change the recipient list
  (`configure_fixed_shares` is admin-only), so exposure is limited to the
  configured shares and the vault's token balance — but recipients can
  `withdraw` those credits.

What the attacker **cannot** do:

- Replace a cycle root (`challenge_and_replace_root` requires admin auth),
  configure fixed shares, create vesting schedules, or change the admin,
  oracle or token (no entry point exists).
- Sweep the vault: `request_sweep`, `execute_sweep` and `cancel_sweep` are
  admin-gated, and a sweep is capped at free funds anyway.
- Withdraw a contributor's credited balance (`withdraw` requires that
  contributor's auth).

Response steps:

1. **Contain.** Disable/delete the oracle CI secret so the relay stops, and
   keep the CI run logs.
2. **Watch for `cycle_posted` events** carrying a root or total that does not
   match the published manifest. For each such cycle still inside its 24-hour
   window, the admin calls `challenge_and_replace_root(cycle_id, correct_root, correct_total)`
   once. Tell contributors not to claim against a suspect root; claims fail
   with `InvalidProof` once the root is replaced.
3. **Replace the key by redeploying** (see Rotation above), since there is no
   on-chain rotation entry point. Stop funding the old vault and sweep its
   remaining free funds as admin after the 72-hour timelock.
4. **Report** through the private channel in [SECURITY.md](../SECURITY.md#reporting-a-vulnerability).
   If the admin key may also have been exposed, treat it as an admin incident
   (sweep requests are timelocked 72 hours, so contributors can withdraw first).

### Monitoring

Alert on these contract events (topic names and fields are frozen — see the
[event schema](contract-reference.md#event-schema-for-indexers)):

| Event | Alert when | Why |
|---|---|---|
| `initialized` | Any occurrence on an existing deployment | `initialize` is one-shot; a second successful call should be impossible. |
| `cycle_posted` | `cycle_id` is out of sequence, or `root`/`total_amount` does not match the manifest published by splitstream-actions; any post outside the scheduled relay run | The relay should only post the expected next cycle from the expected oracle address. |
| `cycle_root_replaced` | Any occurrence | Every replacement is a dispute; confirm the admin did it and that the window was open. |
| `fixed_distributed` | Any distribution not matching the scheduled amount, or a spike in amount/frequency | `distribute_fixed` is oracle-only; unexpected calls mean a compromised or misconfigured relay. |
| `sweep_requested`, `sweep_cancelled`, `sweep_executed` | Any occurrence (page on `sweep_executed`) | Admin-only actions; an unexpected sweep is the highest-severity alert. |
| `vesting_created` | Any occurrence | Admin-only state change; audit unexpected schedules. |

The oracle address itself is visible as the source account of every
`cycle_posted` / `fixed_distributed` transaction; alert on any transaction
from that address that the relay did not produce.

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
- The list may hold at most `MAX_FIXED_SHARES = 32` recipients. More than 32
  fails with `TooManyFixedShares` (21) even if the bps sum to 10 000: the
  distribution loops over the list in one transaction, and the cap keeps it
  inside the transaction budget (~2.6M CPU instructions at 32 recipients).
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

The emergency exit for pooled funds, protected by a 72-hour timelock by default
(admin-configurable down to a 24-hour floor) so a compromised admin key cannot
drain the vault in one transaction.

```rust
request_sweep(to: Address, amount: i128)   // admin auth — starts the timelock clock
execute_sweep()                            // admin auth — after the request's timelock
cancel_sweep()                             // admin auth — any time
set_sweep_timelock(secs: u64)              // admin auth — 24h floor, default 72h
get_sweep_timelock()                       // read-only — configured value
```

| Step | Behavior |
|---|---|
| `request_sweep` | Registers `{ to, amount, requested_at, timelock_secs }` where `timelock_secs` is the configured value captured at request time. Rejects `amount <= 0` with `InvalidAmount`. Emits `sweep_requested`. |
| `request_sweep` again | Overwrites the pending request and **restarts the timelock** from the new `requested_at`. |
| `set_sweep_timelock` | Sets the timelock used by future requests. Rejects `secs < MIN_SWEEP_TIMELOCK_SECS = 86_400` (24h) with `SweepTimelockTooShort` (20), emits `sweep_timelock_changed(old, new)`. A pending request keeps its captured timelock, so lowering the setting never shortens its remaining wait. |
| `execute_sweep` | Requires `elapsed >= request.timelock_secs` (default `SWEEP_TIMELOCK_SECS = 259_200` = 72h) and `amount <=` the vault's free funds. Transfers the amount, clears the request, emits `sweep_executed`. |
| `execute_sweep` before the timelock | `SweepNotReady` (10). |
| `execute_sweep` above free funds | `InsufficientFreeFunds` (18). Free funds are the token balance minus `get_total_credited()` and `get_vesting_reserved()` — see `get_available_funds()`. |
| `execute_sweep` with no request | `NoSweepPending` (11). |
| `cancel_sweep` | Clears any pending request, idempotent, emits `sweep_cancelled(to, amount)` (the discarded recipient and amount) only if a request existed, after the request is cleared. |
| `get_sweep_request` | Read-only view of the pending request: `to`, `amount`, `requested_at`, or `None` when nothing is queued (also after cancel or execute). `ready_at() = requested_at + SWEEP_TIMELOCK_SECS`. |

The timelock is measured in ledger timestamp seconds, not sequence numbers.
The admin can configure it with `set_sweep_timelock` (minimum 24 hours,
default 72 hours); lowering it never shortens a request that is already
pending.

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

## Rotating the admin key (two-step transfer)

```rust
transfer_admin(new_admin: Address)   // admin auth
accept_admin()                       // pending-admin auth
```

Admin handover is deliberately two steps so a typo in the new address cannot
hand the vault to an unusable key: `transfer_admin` only *proposes* the
successor, and the role moves only when that successor signs `accept_admin`.

| Step | Behavior |
|---|---|
| `transfer_admin(new_admin)` | Admin-gated. Stores `new_admin` in persistent storage (`PendingAdmin`, TTL extended ~31 days). Emits `admin_transfer_started(current_admin, new_admin)`. Bumps instance TTL. |
| `transfer_admin` again | The current admin may overwrite the pending address; only the latest pending admin can accept. Emits a fresh `admin_transfer_started`. |
| `accept_admin()` | Requires the pending admin's signature. Swaps `Admin`, clears `PendingAdmin`, bumps instance TTL, emits `admin_transfer_accepted(old_admin, new_admin)`. |
| `accept_admin()` with nothing pending | `NoPendingAdmin` (20). |
| Before accept | The old admin keeps every power; the pending admin has none. |
| After accept | The old admin loses every power; the pending admin is the admin. |

Operational checklist:

1. Confirm the new admin identity controls its key and can sign a transaction
   against the vault.
2. From the current admin call `transfer_admin(new_admin)` and verify the
   `admin_transfer_started(old_admin, new_admin)` event.
3. Optionally verify the old admin still operates the vault (for example
   `configure_fixed_shares`) between the two steps.
4. From the new admin identity call `accept_admin()` and verify the
   `admin_transfer_accepted(old_admin, new_admin)` event.
5. Confirm the old admin is rejected by an admin-gated call (for example
   `configure_fixed_shares` or `request_sweep`) and the new admin succeeds.
6. Complete the handover within the persistent TTL (~31 days, `PERSISTENT_TTL_LEDGERS`
   ledgers); if the pending entry lapses, re-run `transfer_admin`.
7. Update the deployed admin address in the README and contract reference, and
   record the two tx hashes in the operations log.

## Rotating the oracle key

```rust
set_oracle(new_oracle: Address)   // admin auth
```

Use it when the oracle key is compromised or the CI relay moves to a new key.
The rotation is immediate and atomic: from the same transaction on, the old
oracle's `post_cycle_root` and `distribute_fixed` calls fail authorization and
the new oracle can post for any unposted cycle and distribute right away. No
migration is needed — existing cycles, balances and pending sweep state are
untouched. The call bumps the instance TTL and emits
`oracle_changed(old_oracle, new_oracle)`.

Operational checklist:

1. Prepare the new oracle key in the CI relay and confirm its Stellar address
   and that it can sign a transaction.
2. Inspect the vault before rotating: `get_version`, `get_available_funds`,
   `get_sweep_request` and any open cycle via `get_cycle_info`. Check for a
   pending sweep or an unposted cycle the old relay was about to post.
3. From the admin identity call `set_oracle(new_oracle)`. Confirm the
   transaction succeeded and its meta contains `oracle_changed(old, new)` with
   the expected addresses.
4. Immediately replace the oracle secret in the CI relay with the new key and
   trigger or wait for the next `post_cycle_root` / `distribute_fixed`; confirm
   it succeeds under the new key.
5. Confirm the old key is rejected: a `post_cycle_root` or `distribute_fixed`
   signed by the old key must fail with an authorization error (it traps; it
   does not return an error code).
6. Record the rotation (tx hash, old and new oracle address) in the operations
   log and update the deployed-address tables in the README and contract
   reference.
7. A second `set_oracle` call before step 4 simply overwrites the pending new
   oracle and emits another `oracle_changed(current, newer)`.

## Release checklist

Use this for every release that changes the contract:

1. **Version bump in the same commit as any ABI change.** Update
   `CONTRACT_VERSION` in `contracts/vault/src/types.rs` (packed
   `major << 16 | minor << 8 | patch`) together with `version` in
   `contracts/vault/Cargo.toml`. Additive changes bump the minor (or patch)
   component; breaking changes bump the major. The `test::version` suite fails
   if the constant and `Cargo.toml` disagree, and asserts the literal packed
   value — update that literal in the same commit.
2. **Docs.** Record the public-surface change under `[Unreleased]` in
   `CHANGELOG.md` and update `docs/contract-reference.md` (functions, events,
   errors, storage layout). Add any new error variant row so
   `scripts/check_error_docs.py` stays green.
3. **Gates, all green before tagging:**
   `cargo check --all-targets`, `cargo test --all-targets`,
   `cargo clippy --all-targets -- -D warnings`,
   `stellar contract build --package splitstream-vault`, and
   `python3 scripts/malware_scan.py --strict`.
4. **Tag `vX.Y.Z`.** The release workflow builds the wasm twice to confirm
   reproducibility, attests provenance and publishes
   `splitstream_vault.wasm` plus its sha256.
5. **Deploy and smoke-test** with `get_version` (must return the new packed
   value), `get_fixed_shares`, `get_available_funds` and `get_sweep_request`,
   then update the deployed-address tables in the README and contract
   reference.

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
`Vesting`, `SweepRequest`, `CycleClaimedTotal`, `PendingAdmin`) have their own TTL of
`PERSISTENT_TTL_LEDGERS` (535,680 ledgers, about 31 days) and expire
independently. If a persistent entry lapses, its accounting data is lost; no
entry in this contract archives expired data. Monitor TTL headroom for the
instance and for active cycles, especially before the 24-hour challenge window
or a 72-hour sweep timelock. Run this Testnet exercise on a rehearsal vault
before relying on it: let a test entry lapse, restore it, and confirm
`get_cycle_info` and `get_balance` return the expected values.

## What happens when

Failure modes operators ask about. Each row states the user-visible effect from
the code in `contracts/vault/src/` and the recovery action that exists today;
where no recovery exists, the gap is linked to its tracking issue.

| Situation | User-visible effect | Recovery action |
|---|---|---|
| **Oracle offline** (relay down or oracle key unavailable) | No new `post_cycle_root` calls, so new cycles cannot open and claims cannot start for unposted cycles. `distribute_fixed` cannot run. Existing posted cycles keep working: `credit_claim` and `withdraw` still pay contributors, `claim_vested` still pays vesting, and a pending sweep can still be executed by the admin. The admin can still run `admin_distribute_fixed`, `configure_fixed_shares`, `create_vesting` and the sweep functions. | Restore the relay holding the oracle key and resume posting; use `admin_distribute_fixed` for fixed splits meanwhile. There is no on-chain oracle rotation (`set_oracle`) in this release — tracked in #103; the stored oracle address is not readable by a view — tracked in #119; key custody/rotation is tracked in #122. |
| **Admin key lost** | Every admin-gated call fails for everyone: no root replacement inside the 24-hour window, no `configure_fixed_shares`, `admin_distribute_fixed`, `create_vesting`, or `request_sweep`/`execute_sweep`/`cancel_sweep`. Contributors can still claim against an already-posted root (after its window) and withdraw; the oracle can still post roots and run `distribute_fixed`. A pending sweep stays pending and cannot be executed or cancelled. | **No on-chain recovery exists in this release.** There is no admin transfer or rotation function (tracked in #105), no view returning the stored admin (tracked in #119), and no migration entry point (tracked in #170). Recovering the key from custody backups (#122) is the only path; otherwise the admin-gated operations stay unavailable. |
| **Token paused or blacklisting** (the SEP-41 token fixed at `initialize`) | Every function that transfers the token fails when the token call fails: `deposit`, `withdraw`, `claim_vested` and `execute_sweep`. A failed token call aborts the invocation, so the call's state changes roll back: `withdraw` keeps the balance (`take_balance` reverts), `claim_vested` keeps the schedule and `VestingReserved`, `execute_sweep` keeps the pending request. Calls that do not transfer still work: `credit_claim`, `distribute_fixed`/`admin_distribute_fixed`, `configure_fixed_shares`, `create_vesting`, `request_sweep`/`cancel_sweep`, and the views (except `get_available_funds` if the token's `balance` itself fails). Token errors propagate as host errors, not a `SplitStreamError` variant — tracked in #67 and #152. | Wait until the token pauses are lifted or the vault/recipient is no longer blacklisted/frozen, then retry; the failed calls left no partial state and an elapsed sweep timelock still holds. There is no vault-side pause switch (#109) and the token address cannot be changed after `initialize`. If the token is permanently paused or the vault/recipient stays blacklisted, tokens cannot move out of the vault. |
| **Instance TTL lapse** (`INSTANCE_TTL_LEDGERS = 6_311_520`, ~1 year at 5s) | `Admin`, `Oracle`, `Token`, `CreditedTotal` and `VestingReserved` live in instance storage, and every state-changing entry point calls `storage::bump_instance` to extend the instance and code TTL to `INSTANCE_TTL_LEDGERS`. If the instance TTL reaches zero (for example more than a year with no state change), the whole contract is unreachable: every entry point, including read-only views, fails. Funds remain in the vault's token balance but nothing can credit, withdraw, vest-claim or sweep until the instance is restored. | Restore/extend the contract instance and code entries through Soroban RPC or a restore transaction (`stellar contract extend`), then confirm with a read such as `get_fixed_shares`. Step-by-step: [Recovering from a lapsed instance TTL](#recovering-from-a-lapsed-instance-ttl). The contract has no self-heal entry point; long-idle instance TTL coverage is tracked in #86. |
| **Persistent TTL lapse** (`PERSISTENT_TTL_LEDGERS = 535_680`, ~31 days at 5s) | `CycleData`, `CycleClaimed`, `CycleClaimedTotal`, `Balance`, `FixedShares`, `Vesting` and `SweepRequest` each carry their own TTL, extended only when written (reads do not refresh). A lapsed entry is gone and reads fall back to defaults while the aggregate counters still count it: a lapsed `Balance` reads `0` while its share of `CreditedTotal` stays reserved (cannot be withdrawn or swept); a lapsed `CycleData` reads as unposted (`credit_claim` returns `CycleNotFound`, and `post_cycle_root` would accept that cycle id again); a lapsed `CycleClaimed` allows another claim but `CycleClaimedTotal` still caps the cycle total; lapsed `FixedShares` makes distributions a no-op; lapsed `Vesting` returns `NoVestingSchedule` while its remaining amount stays in `VestingReserved`; lapsed `SweepRequest` returns `NoSweepPending`. | Monitor TTL headroom before the 24-hour window and 72-hour timelock and keep active entries fresh by writing them through their entry point (`configure_fixed_shares` rewrites `FixedShares`, `request_sweep` rewrites `SweepRequest`, `create_vesting` rewrites `Vesting`). No entry in this contract archives, restores or migrates expired data: `migrate()` is tracked in #170 and stale-cycle retirement in #171. A truly lapsed entry's accounting cannot be reconstructed on-chain. |
| **RPC outage** | Clients cannot submit transactions or read state, but the contract state does not change. Ledger time keeps advancing, so the 24-hour challenge window (`CHALLENGE_WINDOW_SECS = 86_400` seconds) and 72-hour sweep timelock (`SWEEP_TIMELOCK_SECS = 259_200` seconds) can elapse while no one can call: a posted root becomes claimable and no longer replaceable, and a pending sweep becomes executable. Transactions that never landed have no effect; resubmitting blindly can double-submit non-idempotent calls. | Wait for the RPC provider or switch to another one, then re-read state (`get_claim_context`, `get_cycle_info`, `get_liabilities`) before retrying. If the challenge window was missed during the outage the root is final: post a new cycle with its own 24-hour window — there is no per-cycle cancel (#171). If a pending sweep should not run, `request_sweep` overwrites it and restarts the 72-hour timelock. |

No failure behaviour in this table relies on an admin rescue that the contract
does not implement. Open gaps: oracle rotation (#103), admin rotation (#105),
admin/oracle read views (#119), token failure semantics (#67, #152),
deposits-paused switch (#109), migration entry point (#170), stale-cycle
retirement (#171), long-idle instance TTL coverage (#86).
