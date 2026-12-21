# Contract reference

Everything below is read from `contracts/vault/src/` at the current revision.
Numeric error discriminants are part of the on-chain ABI and must not be
renumbered.

## Public functions

33 public functions: 16 state-changing, 17 read-only views. Events are emitted
through `Events::publish` with a topic tuple and a data payload; the payload is
`()` unless noted.

| Function | Auth | Parameters | Behavior | Event |
|---|---|---|---|---|
| `initialize` | admin | `admin: Address, oracle: Address, token: Address, challenge_window_secs: Option<u64>` | One-time setup. Stores admin, oracle, the SEP-41 token and the challenge window in instance storage; bumps instance TTL. `None` keeps the 86,400s (24h) default; a value outside 3,600–2,592,000 (1h–30d) fails with `InvalidChallengeWindow` (28). | `initialized(admin, oracle, token)` |
| `deposit` | `from` | `from: Address, amount: i128` | Pulls `amount` of the token from `from` into the vault. Rejects a paused vault with `DepositsPaused` (27) and `amount <= 0` with `InvalidAmount`. | `deposit(from, amount)` |
| `post_cycle_root` | oracle | `cycle_id: u64, root: BytesN<32>, total_amount: i128` | Posts a cycle's manifest root. One post per cycle; rejects a repeat with `CycleAlreadyPosted`. Starts the challenge window at the current ledger timestamp. | `cycle_posted(cycle_id, root, total_amount)` with data payload `posted_at` (the topic fields are unchanged, so existing readers keep working) |
| `challenge_and_replace_root` | admin | `cycle_id: u64, new_root: BytesN<32>, new_total_amount: i128` | Replaces a cycle root once, inside the challenge window (24h by default). Preserves `posted_at`. See [protocol mechanics](protocol-mechanics.md#the-challenge-window) and the [SDK edge cases](protocol-mechanics.md#dispute-window-edge-cases-for-sdk-authors). | `cycle_root_replaced(cycle_id, new_root, new_total_amount)` |
| `credit_claim` | contributor | `contributor: Address, cycle_id: u64, amount: i128, proof: Vec<BytesN<32>>` → `i128` | Verifies the Merkle proof against the current root and credits the pull-payment balance. Returns the credited amount (the `amount` argument) on success; error paths are unchanged. Rejects claims before the window closes, double claims, bad proofs, proofs longer than `MAX_PROOF_LEN` (32 siblings, covering up to `2^32` leaves — rejected with `InvalidProof` before any hashing), and cumulative claims above the cycle's `total_amount` (`CycleTotalExceeded`). Sets `claims_started`, locking the root. Bumps instance TTL. | `claim_credited(contributor, cycle_id, amount)` |
| `withdraw` | contributor | `contributor: Address` | Pays out the full claimable balance. Zeroes the stored balance and drops the `CreditedTotal` liability before the token transfer (checks-effects-interactions). Rejects an empty balance with `InsufficientBalance`. Bumps instance TTL. | `withdrawn(contributor, balance)` |
| `configure_fixed_shares` | admin | `shares: Vec<(Address, u32)>` | Validates and stores the basis-point share list. Rejects a sum other than 10 000 with `InvalidShareTotal` and duplicate recipients (adjacent or not) with `DuplicateRecipient` (25), and emits nothing on rejection. The stored share format is unchanged. Bumps instance TTL. | `fixed_shares_configured(count, total_bps)`; both values are computed from the validated list |
| `distribute_fixed` | oracle | `amount: i128` | Credits each recipient `amount * bps / 10_000`. Rejects `amount <= 0` with `InvalidAmount`. Empty share list is a no-op. Bumps instance TTL. | `fixed_distributed(address, share)` once per recipient |
| `admin_distribute_fixed` | admin | `amount: i128` | Same body, event and errors as `distribute_fixed`; only the authorization differs. Bumps instance TTL. | `fixed_distributed(address, share)` once per recipient |
| `create_vesting` | admin | `contributor: Address, total: i128, duration_ledgers: u32` | Creates or re-creates a linear schedule, preserving any already-claimed amount. Rejects `total <= 0`, `duration_ledgers == 0`, or a `total` below the already-claimed amount with `InvalidAmount`. Adjusts `VestingReserved` by the change in outstanding liability. Bumps instance TTL. | `vesting_created(contributor, total, duration_ledgers, previous_claimed)`; `previous_claimed` is `0` on first creation and the preserved `claimed` amount on re-creation |
| `claim_vested` | contributor | `contributor: Address` → `i128` | Transfers the newly vested amount directly, decreasing `VestingReserved` by the same amount. The formula is `vested = total * min(sequence - start_ledger, duration_ledgers) / duration_ledgers` with truncation toward zero; it pays directly, not into the pull-payment balance. Returns the amount claimed; `0` means nothing new has vested and is not an error. Bumps instance TTL. | `vested_claimed(contributor, claimable)`; none when the amount is 0 |
| `request_sweep` | admin | `to: Address, amount: i128` | Registers or overwrites a sweep request, starting the configured sweep timelock (default 72h; see `set_sweep_timelock`). The timelock in force is captured into the request, so later changes cannot shorten it. Rejects `amount <= 0` with `InvalidAmount`. Bumps instance TTL. | `sweep_requested(to, amount)` |
| `execute_sweep` | admin | — | Transfers the requested amount to the destination and clears the request. Rejects an early call with `SweepNotReady` (elapsed below the request's captured timelock), and any amount above the vault's free funds (balance minus credited balances and vesting liability) with `InsufficientFreeFunds`. Bumps instance TTL. | `sweep_executed(to, amount)` |
| `cancel_sweep` | admin | — | Clears any pending request. Idempotent: no error and no event when nothing is pending. When a request existed, emits `sweep_cancelled(to, amount)` only after the request has been cleared. Bumps instance TTL. | `sweep_cancelled(to, amount)`; only when a request existed |
| `set_deposits_paused` | admin | `paused: bool` | Pauses or resumes new deposits (incident switch). Stores the flag in instance storage and bumps instance TTL. While paused, `deposit` fails with `DepositsPaused` (27); claims, withdrawals, vesting and sweeps keep working. | `deposits_paused_changed(paused)` |
| `set_sweep_timelock` | admin | `secs: u64` | Updates the sweep timelock. Rejects `secs < MIN_SWEEP_TIMELOCK_SECS` (86 400s = 24h) with `SweepTimelockTooShort`. Only requests made after the change use the new value; a pending request keeps the timelock captured at request time, so lowering the setting never shortens its remaining wait. Bumps instance TTL. | `sweep_timelock_changed(old, new)` |
| `set_min_deposit` | admin | `amount: i128` | Sets the minimum deposit accepted by `deposit` (default 0). Rejects a negative amount with `InvalidAmount`. Bumps instance TTL. | `min_deposit_set(amount)` |
| `migrate` | admin | — | Idempotent schema migration from the stored `SchemaVersion` to `CURRENT_SCHEMA_VERSION` (1). Rejects a newer stored version with `UnsupportedSchemaVersion` (22). Bumps instance TTL. | `schema_migrated(from, to)` when a step runs |
| `retire_cycle` | admin | `cycle_id: u64` | Retires an unclaimed cycle after `RETIREMENT_GRACE_SECS` (30 days) from `posted_at`. Rejects claims or a late retry with `CycleRetired` (23), and a cycle whose claims started with `ClaimsAlreadyStarted` (16). Does not change balances or totals. Bumps instance TTL. | `cycle_retired(cycle_id)` |
| `get_admin` | none | — → `Result<Address, SplitStreamError>` | Stored admin address. Returns `NotInitialized` (1) before `initialize`. Read-only: no writes, no TTL bump, no event. | — |
| `get_oracle` | none | — → `Result<Address, SplitStreamError>` | Stored oracle address. Returns `NotInitialized` (1) before `initialize`. Read-only: no writes, no TTL bump, no event. | — |
| `get_balance` | none | `contributor: Address` → `i128` | Claimable pull-payment balance; `0` when never credited. | — |
| `get_cycle_info` | none | `cycle_id: u64` → `Option<CycleInfo>` | `root`, `total_amount`, `posted_at`, `claims_started`, `replaced`. | — |
| `get_cycle_root` | none | `cycle_id: u64` → `Option<BytesN<32>>` | Stored Merkle root, or `None` when unposted. Matches `get_cycle_info().root` before and after replacement. | — |
| `has_claimed` | none | `cycle_id: u64, contributor: Address` → `bool` | Whether this contributor has claimed for this cycle. | — |
| `get_claim_context` | none | `cycle_id: u64, contributor: Address` → `ClaimContext` | Single-snapshot read: `root`, `total_amount`, `posted_at`, `claims_open`, `claimed`, `balance`. No writes and no TTL bump. | — |
| `get_claim_status` | none | `contributor: Address, cycle_id: u64` → `ClaimStatus` | Composite read-only claim view: `cycle_posted`, `claimed`, `credited_amount` (the contributor's pull-payment balance, same as `get_balance`), `claims_open` and `deadline` (`posted_at + 86_400`). An unposted cycle reports `cycle_posted = false`, `claims_open = false`, `deadline = 0`. No writes, no TTL bump and no event. | — |
| `get_metadata` | none | — → `ContractMetadata` | Compile-time contract identity: `name` (`"SplitStreamVault"`), `version` (the crate's semantic version, `0.1.0`, shared with `get_version()`), `author` (`"SplitStream Labs"`). Values are compile-time constants: no storage read/write, no auth and no TTL bump. | — |
| `get_sweep_timelock` | none | — → `u64` | Configured sweep timelock in seconds; returns `SWEEP_TIMELOCK_SECS` (259 200 = 72h) when `set_sweep_timelock` has never been called. | — |
| `get_challenge_window_secs` | none | — → `u64` | Challenge window in seconds, fixed at `initialize`; returns `DEFAULT_CHALLENGE_WINDOW_SECS` (86 400 = 24h) when the vault never stored one. Read-only. | — |
| `get_vesting` | none | `contributor: Address` → `Option<VestingData>` | `total`, `claimed`, `start_ledger`, `duration_ledgers`. | — |
| `get_vesting_remaining` | none | `contributor: Address` → `i128` | `total - claimed`, floored at zero, for the contributor's vesting schedule; `0` when there is no schedule. Canonical replacement for recomputing the difference client-side. No writes, no TTL bump, no event. | — |
| `get_fixed_shares` | none | — → `Vec<(Address, u32)>` | The configured split list; empty when never configured. | — |
| `get_fixed_share` | none | `recipient: Address` → `Option<u32>` | Single-recipient lookup into the configured split list: the recipient's basis points, or `None` when shares are unconfigured or the address is absent. Consistent with `get_fixed_shares`. No writes, no TTL bump, no event. | — |
| `get_total_credited` | none | — → `i128` | Sum of every contributor's outstanding pull-payment balance. | — |
| `get_vesting_reserved` | none | — → `i128` | Outstanding vesting liability, `sum(total - claimed)`. | — |
| `get_available_funds` | none | — → `i128` | Token balance minus both liabilities, floored at zero. The cap on `execute_sweep`. | — |
| `get_next_sweep_at` | none | — → `Option<u64>` | Earliest ledger timestamp at which the pending sweep can execute (`requested_at + timelock_secs`, the timelock captured in the request), or `None` when no request is pending (never requested, cancelled or executed). Read-only: no writes and no TTL bump. | — |
| `get_available_funds_breakdown` | none | — → `AvailableFundsBreakdown` | Struct with `on_hand`, `credited`, `reserved` and `available` (= max(0, on_hand - credited - reserved)); all arithmetic saturates. | — |
| `has_sweep_pending` | none | — → `bool` | True while a sweep request is pending; false after execute/cancel or before initialize. | — |
| `get_liabilities` | none | — → `Liabilities` | One-call liability snapshot: `credited_total`, `vesting_reserved`, and `total`, the saturating sum of the two. Matches `get_total_credited()` and `get_vesting_reserved()` without straddling two calls. Read-only: no writes and no TTL bump. | — |

## Authorization

The exact address that must sign each call, read from the `require_auth()`
calls in `contracts/vault/src/`. All 25 public functions are listed: 14
state-changing entry points, each calling `require_auth()` on one address, and
11 read-only views that never require auth.

| Function | Required signer | What the signer gates and why |
|---|---|---|
| `initialize` | admin (the `admin` argument) | One-time setup of admin, oracle, token and challenge window. The `admin` argument must sign. `AlreadyInitialized` is checked before `require_auth`, so a second call reports that error rather than an auth trap. |
| `deposit` | contributor (the `from` argument) | Only the token owner can pull its tokens into the vault: `deposit` calls `token.transfer(from -> vault)` and `from` must authorize the pull. |
| `post_cycle_root` | oracle | Only the CI relay commits a cycle's payout-manifest root. |
| `challenge_and_replace_root` | admin | Maintainers, not the relay, control the single in-window correction; the oracle cannot override its own dispute window. |
| `credit_claim` | contributor (the `contributor` argument) | Only the claimant can credit its own pull-payment balance. |
| `withdraw` | contributor (the `contributor` argument) | Only the owner of a balance can pull it out, zeroing the balance before the transfer. |
| `configure_fixed_shares` | admin | Governance sets the basis-point waterfall that must sum to 10 000. |
| `distribute_fixed` | oracle | Automated cycle trigger for fixed-share credits. See the note below on its admin twin. |
| `admin_distribute_fixed` | admin | Manual twin of `distribute_fixed`: same internal body, credits, events and errors, admin auth instead of oracle auth. |
| `create_vesting` | admin | Governance creates or re-creates retention schedules. |
| `claim_vested` | contributor (the `contributor` argument) | Only the beneficiary can trigger the direct vesting transfer. |
| `request_sweep` | admin | Starts the 72-hour timelock for a treasury sweep. |
| `execute_sweep` | admin | Moves free funds after the timelock; the same key that requested it. |
| `cancel_sweep` | admin | Clears the pending request; the same key as request/execute. |
| `set_deposits_paused` | admin | Incident switch: pauses or resumes new deposits. |
| `get_balance` | none | Read-only view. |
| `get_cycle_info` | none | Read-only view. |
| `get_cycle_root` | none | Read-only view. |
| `has_claimed` | none | Read-only view. |
| `get_claim_context` | none | Read-only view. |
| `get_vesting` | none | Read-only view. |
| `get_fixed_shares` | none | Read-only view. |
| `get_total_credited` | none | Read-only view. |
| `get_vesting_reserved` | none | Read-only view. |
| `get_available_funds` | none | Read-only view (calls the token's read-only `balance`). |
| `get_liabilities` | none | Read-only view. |
| `get_next_sweep_at` | none | Read-only view. |

Roles:

- **admin** — the maintainer key stored by `initialize` (`DataKey::Admin`). It
  gates disputes, fixed-share configuration, vesting creation and sweeps.
- **oracle** — the CI relay key stored by `initialize` (`DataKey::Oracle`). It
  posts cycle roots and triggers automated fixed distributions.
- **contributor** — the address passed as the call's `contributor` or `from`
  argument. It must sign for its own claims, withdrawals, vesting claims and
  deposits; no other key can authorize on its behalf.
- **none** — read-only views. They never call `require_auth()`, perform no
  storage writes, and never bump a TTL.

Notes:

- **`distribute_fixed` is oracle-gated; `admin_distribute_fixed` is the admin
  twin**, not a second oracle path. The split exists because the SDK removed
  caller introspection and a failed `require_auth` aborts the invocation, so
  an "admin OR oracle" check cannot be expressed in one function. Both
  delegate to `fixed_split::internal_distribute_fixed`, so credits and
  `fixed_distributed` events are identical (ADR 0003).
- **Read-only views never require auth.** Calling one needs no signature,
  changes no state, and is safe to simulate from any address.
- Neither admin nor oracle can be changed after `initialize`: there is no
  rotation function in this release (tracked in #103 and #105), and no view
  returns the stored admin, oracle or token (admin and oracle views tracked in
  #119).
- `SplitStreamError::Unauthorized` (3) is never returned: `require_auth`
  aborts the invocation on a missing signature rather than returning an error
  variant.
- The table matches the code and the planned per-address authorization matrix
  test tracked in #49.

## Event schema for indexers

Event topic names are frozen ABI and must not change. Unless noted, the data
payload is `()`. The table matches the event snapshot tests in `test.rs`.

| Event topic | Topic fields | Data payload | Emitting function |
|---|---|---|---|
| `initialized` | `admin, oracle, token` | none | `initialize` |
| `deposit` | `from, amount` | none | `deposit` |
| `cycle_posted` | `cycle_id, root, total_amount` | none | `post_cycle_root` |
| `cycle_root_replaced` | `cycle_id, new_root, new_total_amount` | none | `challenge_and_replace_root` |
| `claim_credited` | `contributor, cycle_id, amount` | none | `credit_claim` |
| `withdrawn` | `contributor, balance` | none | `withdraw` |
| `fixed_shares_configured` | `count, total_bps` | none | `configure_fixed_shares` (nothing emitted when rejected) |
| `fixed_distributed` | `address, share` | none | `distribute_fixed`, `admin_distribute_fixed` |
| `vesting_created` | `contributor, total, duration_ledgers, previous_claimed` | none | `create_vesting` |
| `vested_claimed` | `contributor, claimable` | none | `claim_vested` (only when amount > 0) |
| `sweep_requested` | `to, amount` | none | `request_sweep` |
| `sweep_executed` | `to, amount` | none | `execute_sweep` |
| `sweep_cancelled` | none | none | `cancel_sweep` (only when a request existed) |
| `deposits_paused_changed` | `paused` | none | `set_deposits_paused` |
| `sweep_cancelled` | `to, amount` | none | `cancel_sweep` (only when a request existed; emitted after the request is cleared) |
| `sweep_timelock_changed` | `old, new` | none | `set_sweep_timelock` |

Example: decode `claim_credited` with the SDK by matching the topic tuple and
reading the topic fields:

```rust
if topic == (Symbol::new(&env, "claim_credited"), contributor, cycle_id, amount) {
    // amount was credited to contributor for cycle_id
}
```
See the [developer guide](developer-guide.md#event-schema) for the indexer notes.

Notes:

- `deposit` and `withdraw` call the SEP-41 token contract's `transfer` through
  `MuxedAddress`.
- `credit_claim` verifies the proof against the root **and** tracks
  `CycleClaimedTotal(cycle_id)`: cumulative claims may not exceed
  `total_amount`, so a root whose leaves sum higher than the posted total cannot
  over-pay.
- Proof length is capped by `MAX_PROOF_LEN = 32` (`contracts/vault/src/merkle.rs`),
  exported as `splitstream_vault::merkle::MAX_PROOF_LEN` and re-exported at the
  crate root for SDK clients to mirror. 32 siblings cover a tree of up to
  `2^32` (~4 billion) leaves. The check is a cheap `len()` comparison performed
  in `credit_claim` (and again in `verify_proof`) before any hashing loop: a
  longer proof returns `InvalidProof` (7) immediately, so a caller cannot burn
  the invocation budget on hashing an oversized vector. The frozen leaf format
  and sorted-pair hashing are unchanged.
- Instance TTL is bumped by every state-changing function: `initialize`,
  `deposit`, `post_cycle_root`, `challenge_and_replace_root`, `credit_claim`,
  `withdraw`, `configure_fixed_shares`, `set_dust_sink`, `distribute_fixed`,
  `admin_distribute_fixed`, `create_vesting`, `claim_vested`, `request_sweep`,
  `execute_sweep`, `cancel_sweep`, `set_sweep_timelock`, `set_deposits_paused`.
  A lapsed instance makes every entry point unreachable, including reads, so no
  hot path may skip the bump.
- `get_metadata` reads no storage at all: it returns compile-time constants
  (`METADATA_NAME`, `CONTRACT_VERSION`, `METADATA_AUTHOR`) and never bumps TTL.
- The sweep timelock defaults to `SWEEP_TIMELOCK_SECS = 259_200` (72h) for
  existing deployments and freshly initialized vaults. `set_sweep_timelock`
  can only raise or lower it within `MIN_SWEEP_TIMELOCK_SECS = 86_400` (24h)
  and above; each pending `SweepRequest` stores the timelock captured when it
  was requested.
- `configure_fixed_shares` accepts at most `MAX_FIXED_SHARES = 32` recipients.
  At the cap, one `distribute_fixed` call was measured at ~2.6M CPU
  instructions and ~0.72MB memory in the SDK test estimator (see
  `distribute_fixed_at_max_recipients_cost_is_bounded`), well inside the
  transaction budget.
- `get_next_sweep_at` is the client countdown source for a pending sweep: it
  already applies the timelock captured in the request, so clients do not need
  to duplicate the timelock or derive it from `requested_at`.
- `get_available_funds` reads the token contract and needs `Token` to be set;
  before `initialize` it returns `0`. There is still no view for the token
  address; `get_admin` and `get_oracle` return `NotInitialized` (1) before
  `initialize` and never bump TTL or emit events.
- `get_vesting_remaining` and `get_fixed_share` are pure reads: they write
  nothing, emit no event and do not extend any TTL. `get_vesting_remaining`
  returns `total - claimed` floored at zero (`0` with no schedule);
  `get_fixed_share` returns the same basis points as the matching entry of
  `get_fixed_shares`, or `None` when unconfigured or absent.
- `credit_claim` returns the credited amount (`i128`) on success. The
  `claim_credited` event and the error set are unchanged; a caller that ignores
  the return value still compiles and behaves identically. SDKs and indexers
  can use the returned amount instead of a follow-up `get_balance` call, and
  should not infer anything from the return value on error.
- `get_total_credited` and `get_vesting_reserved` are the liability ledger the
  sweep cap is derived from. They live in instance storage and are maintained
  transactionally with the balance writes they track. `get_liabilities()`
  returns both values and their saturating sum (`total`) from one invocation,
  so a solvency check cannot straddle two ledger states.

### Event topic constants

Every topic is a public constant in `contracts/vault/src/types.rs` and an emit
site uses the constant. Topic strings are frozen ABI:
`EVENT_INITIALIZED`, `EVENT_DEPOSIT`, `EVENT_CYCLE_POSTED`,
`EVENT_CYCLE_ROOT_REPLACED`, `EVENT_CLAIM_CREDITED`, `EVENT_WITHDRAWN`,
`EVENT_FIXED_SHARES_CONFIGURED`, `EVENT_FIXED_DISTRIBUTED`,
`EVENT_DUST_SINK_CONFIGURED`,
`EVENT_VESTING_CREATED`, `EVENT_VESTED_CLAIMED`, `EVENT_SWEEP_REQUESTED`,
`EVENT_SWEEP_EXECUTED`, `EVENT_SWEEP_CANCELLED`,
`EVENT_SWEEP_TIMELOCK_CHANGED`, `EVENT_DEPOSITS_PAUSED_CHANGED`.

Example client check: `get_claim_status(contributor, cycle_id)` returns the
claimer's whole state — `cycle_posted`, `claimed`, `credited_amount`,
`claims_open` and `deadline` — in one simulation, replacing the separate
`has_claimed`, `get_balance` and `get_cycle_info` calls. An unposted cycle is
explicit (`cycle_posted = false`, `deadline = 0`) rather than an error.

Example client check: `get_claim_context(1, contributor)` returns `root`,
`claims_open`, `claimed` and `balance` in one simulation. Before this view a
client needed separate calls to `get_cycle_info`, `has_claimed` and
`get_balance`; after, one call returns the same snapshot.

## Errors

`SplitStreamError` has 27 variants. Variants 1–27 are the complete enum.

| Code | Variant | Meaning |
|---|---|---|
| 1 | `NotInitialized` | The contract has not been initialized. |
| 2 | `AlreadyInitialized` | `initialize` was already called. |
| 3 | `Unauthorized` | The caller is not authorized for this action. |
| 4 | `CycleAlreadyPosted` | A root has already been posted for this cycle. |
| 5 | `CycleNotFound` | No cycle exists for this id. |
| 6 | `AlreadyClaimed` | This contributor has already claimed for this cycle. |
| 7 | `InvalidProof` | The submitted Merkle proof does not match the stored root, or is longer than `MAX_PROOF_LEN` (32 siblings). |
| 8 | `InsufficientBalance` | No claimable balance to withdraw. |
| 9 | `InvalidShareTotal` | The fixed-share basis points do not sum to 10 000. |
| 10 | `SweepNotReady` | The sweep timelock (72h default, or the configured value captured by the request) has not elapsed. |
| 11 | `NoSweepPending` | There is no pending sweep request. |
| 12 | `InvalidAmount` | The amount is not valid for this operation. |
| 13 | `ClaimsNotYetOpen` | The challenge window has not elapsed; claims are not open. |
| 14 | `ChallengeWindowClosed` | The 24h window has closed; the root can no longer be replaced. |
| 15 | `RootAlreadyReplaced` | This cycle's root has already been replaced once. |
| 16 | `ClaimsAlreadyStarted` | Claims have started; the root is final. |
| 17 | `NoVestingSchedule` | The contributor has no vesting schedule to claim against. |
| 18 | `InsufficientFreeFunds` | The sweep would take funds reserved for credited balances or vesting. |
| 19 | `CycleTotalExceeded` | Claims for this cycle would exceed the posted `total_amount`. |
| 20 | `SweepTimelockTooShort` | `set_sweep_timelock` was given a value below the 24h floor. |
| 21 | `TooManyFixedShares` | `configure_fixed_shares` was given more than `MAX_FIXED_SHARES` (32) recipients. |
| 22 | `UnsupportedSchemaVersion` | Stored schema version is newer than this contract supports. | Do not downgrade the contract; use the matching wasm. |
| 23 | `CycleRetired` | The cycle was retired by the admin. | Use a new cycle. |
| 24 | `RetirementGracePeriodActive` | The 30-day retirement grace period has not elapsed. | Wait until `posted_at + 2_592_000`. |
| 25 | `DuplicateRecipient` | `configure_fixed_shares` repeats a recipient address. | Remove the duplicate entry. |
| 26 | `NoPendingAdmin` | `accept_admin` called with no pending admin transfer. | Have the current admin call `transfer_admin` first. |
| 27 | `DepositsPaused` | New deposits are paused by the admin incident switch. |
| 28 | `InvalidChallengeWindow` | `initialize` got a challenge window outside 3 600–2 592 000 seconds (1h–30d). |

`Unauthorized` (3) is declared but no function returns it: authorization is
enforced by `require_auth`, which aborts the invocation rather than returning an
error.

### Dispute-window edge cases for clients

Full client rules and the tests that pin them are in
[protocol mechanics](protocol-mechanics.md#dispute-window-edge-cases-for-sdk-authors).
The short version, around `deadline = posted_at + 86_400`
(`CHALLENGE_WINDOW_SECS`):

| Phase | `credit_claim` can return | `challenge_and_replace_root` can return |
|---|---|---|
| Before deadline (`elapsed < 86_400`) | `ClaimsNotYetOpen` (13); `CycleNotFound` (5) and `InvalidAmount` (12) are checked earlier and can win | success (sets `replaced`, once), `RootAlreadyReplaced` (15) on a second call, `CycleNotFound` (5) |
| At deadline (`elapsed == 86_400`) | success, `AlreadyClaimed` (6), `InvalidProof` (7), `CycleTotalExceeded` (19), `CycleNotFound` (5), `InvalidAmount` (12) | `ChallengeWindowClosed` (14), or `ClaimsAlreadyStarted` (16) if a claim already landed |
| After deadline (`elapsed > 86_400`) | same as at the deadline | `ChallengeWindowClosed` (14) while unclaimed; `ClaimsAlreadyStarted` (16) once any claim succeeded |

- Replacement preserves `posted_at`: the 24-hour window never restarts.
- A replaced root invalidates proofs built from the old manifest — claims for
  the old proof fail with `InvalidProof` (7).
- `post_cycle_root` rejects an already-posted `cycle_id` with
  `CycleAlreadyPosted` (4) in every phase.
- `get_claim_context(cycle_id, contributor)` returns `root`, `total_amount`,
  `posted_at`, `claims_open`, `claimed` and `balance` in one read-only call;
  `get_cycle_info` additionally exposes `claims_started` and `replaced`.
  `get_claim_context` does not return `replaced` — compare `root` to detect a
  replacement.

## Deployed — Testnet

| | |
|---|---|
| Vault contract | `CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT` |
| Token contract | `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC` (native XLM SAC) |
| Admin | `GDTEFWNE6KIWYKU4GIVINPIIQ26E2ZMNCHCQOHFUIEFV3E4UJWVROB54` |
| Oracle | `GAW3G4BHBS37J2V3TBX4FGTIY3JXUF6YG44AAQDRV7QE2KHBEMROMJVX` |
| Explorer | https://stellar.expert/explorer/testnet/contract/CB456KGXH4233BHW5BUEJMN6OJ4ZMWMPP3OXJU5HVQ2T2F7A7XHWLTAT |
| Network | Test SDF Network ; September 2015 (Testnet) |
| Deploy tx | https://stellar.expert/explorer/testnet/tx/05486762036ebad10fb488e657fe4efaa625a5a1438b397e86ee09727a937592 |
| `initialize` tx | https://stellar.expert/explorer/testnet/tx/fcf562b961ff3c6c240687eaf6d3546ae1c830d28abc60fa4d08f9af43262483 |

This is the hardened revision. The ABI change is additive: the 22 earlier
functions plus seven additive entry points (29 total), with no signature or
error renumbering. The earlier deployment at
`CCC2LP2LOYZOLA2JW4C4K7JMR3TRJZIKHDSQYSFJ3R3MCDJLVBT3PZOC` is superseded.

One SEP-41 token per deployment, fixed at `initialize`.

## Storage layout

`DataKey` is the `#[contracttype]` enum addressing every entry:

```rust
pub enum DataKey {
    Admin,                        // instance
    Oracle,                       // instance
    Token,                        // instance
    CycleData(u64),               // persistent
    CycleClaimed(u64, Address),   // persistent
    Balance(Address),             // persistent
    CreditedTotal,                // instance
    VestingReserved,              // instance
    CycleClaimedTotal(u64),       // persistent
    FixedShares,                  // persistent
    Vesting(Address),             // persistent
    SweepRequest,                 // persistent
    SchemaVersion,                // instance
    CycleRetired(u64),            // persistent
    SweepTimelock,                // instance
    DepositsPaused,               // instance
}
```

**Instance** — `Admin`, `Oracle`, `Token`, `CreditedTotal`, `VestingReserved`, `SchemaVersion`, `SweepTimelock`, `DepositsPaused`. Small, always needed, and read by nearly every call. Bumped to
`INSTANCE_TTL_LEDGERS = 6_311_520` (~1 year at 5s ledgers) via
`storage::bump_instance`, from every state-changing function.

**Persistent** — everything else. Each write extends the entry to
`PERSISTENT_TTL_LEDGERS = 535_680` (~31 days at 5s) in the same call, via
`storage::bump_persistent`. A missing `extend_ttl` is the classic Soroban bug:
the entry expires and the accounting silently vanishes. No entries use
temporary storage.

`CreditedTotal` and `VestingReserved` are the liability ledger behind the sweep
cap: `execute_sweep` may move at most `balance(vault) - CreditedTotal -
VestingReserved`.

TTL additions:

- Counts are per-entry: `CycleData`, `CycleClaimed`, `Balance`, `Vesting`,
  `SweepRequest` and `PendingAdmin` each carry their own clock. `FixedShares` is
  bumped only when `configure_fixed_shares` runs.
- Only writes bump. A read of a 31-day-old `CycleData` does not refresh it, and
  a cycle whose claims have not started within that window can lapse.
- `SweepRequest` is persistent rather than temporary because temporary entries
  have a Mainnet maximum TTL of 17 280 ledgers (~1 day), shorter than the 72-hour
  sweep timelock. A request in temporary storage would expire before it could be
  executed.
- `PendingAdmin` is persistent so a two-step admin handover survives a ledger
  jump between `transfer_admin` and `accept_admin`: the entry is written with
  `PERSISTENT_TTL_LEDGERS` (~31 days) and removed on accept (or when a new
  `transfer_admin` overwrites it, which also extends the TTL again).

## Error troubleshooting

`SplitStreamError` discriminants 1-27 are frozen ABI.

| Code | Variant | Cause | Action | Owner |
|---|---|---|---|---|
| 1 | `NotInitialized` | Contract has not been initialized. | Deployer must call `initialize` first. | Maintainer |
| 2 | `AlreadyInitialized` | `initialize` was called twice. | Use the existing deployment. | Maintainer |
| 3 | `Unauthorized` | Reserved; auth failures abort via `require_auth`. | Check the signer key. | Client |
| 4 | `CycleAlreadyPosted` | A root already exists for this cycle id. | Use a new cycle id. | Maintainer |
| 5 | `CycleNotFound` | No cycle exists for this id. | Check the cycle id or wait for posting. | Client |
| 6 | `AlreadyClaimed` | Contributor already claimed for this cycle. | Do not claim again. | Client |
| 7 | `InvalidProof` | Proof does not match the stored root or leaf encoding, or exceeds `MAX_PROOF_LEN` (32) siblings. | Rebuild the proof from the current manifest and keep it within `MAX_PROOF_LEN`. | Client |
| 8 | `InsufficientBalance` | No claimable balance to withdraw. | Claim first or check `get_balance`. | Client |
| 9 | `InvalidShareTotal` | Fixed shares do not sum to 10,000 bps. | Fix the share list. | Maintainer |
| 10 | `SweepNotReady` | Sweep timelock not elapsed. | Wait until `get_next_sweep_at()` returns a timestamp at or before the current ledger timestamp (`requested_at + timelock_secs`; default 259_200 = 72h; floor 86_400 = 24h). | Maintainer |
| 11 | `NoSweepPending` | No sweep request exists. | Call `request_sweep` first. | Maintainer |
| 12 | `InvalidAmount` | Amount is zero, negative or otherwise invalid. | Send a positive integer amount. | Client |
| 13 | `ClaimsNotYetOpen` | 24h challenge window has not elapsed. | Wait until `posted_at + 86_400`. | Client |
| 14 | `ChallengeWindowClosed` | 24h window has closed. | Post a new cycle; the root is final. | Maintainer |
| 15 | `RootAlreadyReplaced` | A cycle root was already replaced once. | Use the replacement or a new cycle. | Maintainer |
| 16 | `ClaimsAlreadyStarted` | A claim succeeded; the root is locked. | Use the new cycle path. | Maintainer |
| 17 | `NoVestingSchedule` | Contributor has no vesting schedule. | Admin must call `create_vesting`. | Maintainer |
| 18 | `InsufficientFreeFunds` | Sweep exceeds `balance - credited - reserved`. | Lower the sweep or settle liabilities first. | Maintainer |
| 19 | `CycleTotalExceeded` | Claims exceed the cycle's `total_amount`. | Challenge the root inside the window or post a new cycle. | Maintainer |
| 20 | `SweepTimelockTooShort` | `set_sweep_timelock` value is below `MIN_SWEEP_TIMELOCK_SECS = 86_400`. | Use at least 86 400 seconds (24h). | Maintainer |
| 21 | `TooManyFixedShares` | `configure_fixed_shares` got more than `MAX_FIXED_SHARES = 32` recipients. | Trim the share list to at most 32 entries. | Maintainer |
| 22 | `UnsupportedSchemaVersion` | Stored schema version is newer than this contract supports. | Do not downgrade; use the matching wasm. | Maintainer |
| 23 | `CycleRetired` | The cycle was retired by the admin. | Use a new cycle. | Client |
| 24 | `RetirementGracePeriodActive` | The 30-day retirement grace period has not elapsed. | Wait until `posted_at + 2_592_000`. | Client |
| 27 | `DepositsPaused` | New deposits are paused. | Wait for the admin to call `set_deposits_paused(false)` or check the pause status with the admin. | Client |
| 28 | `InvalidChallengeWindow` | `initialize` got a challenge window outside `MIN_CHALLENGE_WINDOW_SECS = 3_600` – `MAX_CHALLENGE_WINDOW_SECS = 2_592_000`. | Pass a value in range, or `None` for the 24h default. | Maintainer |

The script `scripts/check_error_docs.py` checks this table covers every variant
and discriminant in `contracts/vault/src/errors.rs`.

## Storage layout table

| DataKey variant | Storage type | Writer(s) | TTL constant |
|---|---|---|---|
| `Admin` | instance | `initialize` | `INSTANCE_TTL_LEDGERS` |
| `Oracle` | instance | `initialize` | `INSTANCE_TTL_LEDGERS` |
| `Token` | instance | `initialize` | `INSTANCE_TTL_LEDGERS` |
| `CreditedTotal` | instance | balance writes in `storage.rs` | `INSTANCE_TTL_LEDGERS` |
| `VestingReserved` | instance | `create_vesting`, `claim_vested` | `INSTANCE_TTL_LEDGERS` |
| `SweepTimelock` | instance | `set_sweep_timelock` | `INSTANCE_TTL_LEDGERS` |
| `SchemaVersion` | instance | `migrate` | `INSTANCE_TTL_LEDGERS` |
| `CycleRetired(u64)` | persistent | `retire_cycle` | `PERSISTENT_TTL_LEDGERS` |
| `DepositsPaused` | instance | `set_deposits_paused` | `INSTANCE_TTL_LEDGERS` |
| `CycleData(u64)` | persistent | `post_cycle_root`, `challenge_and_replace_root`, `credit_claim` | `PERSISTENT_TTL_LEDGERS` |
| `CycleClaimed(u64, Address)` | persistent | `credit_claim` | `PERSISTENT_TTL_LEDGERS` |
| `CycleClaimedTotal(u64)` | persistent | `credit_claim` | `PERSISTENT_TTL_LEDGERS` |
| `Balance(Address)` | persistent | `add_balance`, `take_balance` | `PERSISTENT_TTL_LEDGERS` |
| `FixedShares` | persistent | `configure_fixed_shares` | `PERSISTENT_TTL_LEDGERS` |
| `Vesting(Address)` | persistent | `create_vesting`, `claim_vested` | `PERSISTENT_TTL_LEDGERS` |
| `SweepRequest` | persistent | `request_sweep` (cleared by `execute_sweep`/`cancel_sweep`) | `PERSISTENT_TTL_LEDGERS` |
| `DustSink` | persistent | `set_dust_sink` | `PERSISTENT_TTL_LEDGERS` |

`SweepRequest` is persistent because the default 72-hour timelock (24-hour
floor) is longer than the temporary-storage maximum TTL (~17,280 ledgers, about
one day on Mainnet). The table is part of the frozen storage/ABI contract: do
not rename or reorder keys; `SweepTimelock` and `SweepRequestUnlockAt` are
appended at the end.
See the [developer guide](developer-guide.md#storage-layout) for the layout
rationale.
